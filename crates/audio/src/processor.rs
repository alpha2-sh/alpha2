use alpha2_time::MediaTime;

/// Validated channel organization used at every host boundary.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ChannelLayout {
    /// One centered channel.
    Mono,
    /// Left and right channels.
    Stereo,
}

impl ChannelLayout {
    /// Validates and converts a channel count.
    #[must_use]
    pub const fn from_channels(channels: usize) -> Option<Self> {
        match channels {
            1 => Some(Self::Mono),
            2 => Some(Self::Stereo),
            _ => None,
        }
    }

    /// Returns the number of planar channels.
    #[must_use]
    pub const fn channels(self) -> usize {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
        }
    }
}

/// Current host transport state supplied without consulting a platform clock.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum TransportState {
    /// Processing is paused or stopped.
    #[default]
    Stopped,
    /// Timeline time advances with generated samples.
    Playing,
}

/// Immutable information for one DSP invocation.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ProcessCtx {
    /// Timeline position of the first sample in this block.
    pub position: MediaTime,
    /// Exact project-rate sample index of the first sample in this block.
    ///
    /// Exact even at rates that do not divide [`alpha2_time::TICKS_PER_SECOND`].
    pub sample_position: i64,
    /// Project sample rate. Resampling belongs at the host boundary.
    pub sample_rate: u32,
    /// Current transport state.
    pub transport: TransportState,
}

impl ProcessCtx {
    /// This context moved by `samples` (negative moves earlier), with `position` recomputed and
    /// rounded down to a tick. Zero leaves it unchanged.
    #[must_use]
    pub fn offset_by(&self, samples: i64) -> Self {
        if samples == 0 {
            return *self;
        }
        let sample_position = self.sample_position.saturating_add(samples);
        let ticks = (i128::from(sample_position) * i128::from(alpha2_time::TICKS_PER_SECOND))
            .div_euclid(i128::from(self.sample_rate.max(1)));
        let ticks = i64::try_from(ticks).unwrap_or(if ticks < 0 { i64::MIN } else { i64::MAX });
        Self {
            position: MediaTime::from_ticks(ticks),
            sample_position,
            ..*self
        }
    }
}

/// Opaque processor state saved outside the real-time process path.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StateBlob(Vec<u8>);

impl StateBlob {
    /// Creates an opaque state value from owned bytes.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Returns the serialized bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// Why a processor, [`crate::ProcessorChain`] or [`crate::AudioGraph`] refuses a saved state.
/// A refused state changes nothing.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum StateError {
    /// The state was saved by a different processor, preparation or chain, or is truncated.
    Mismatch,
    /// The state fits but holds impossible values, such as an out-of-range cursor or a
    /// non-finite value.
    Invalid,
}

impl core::fmt::Display for StateError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(match self {
            Self::Mismatch => "the saved state was made by a processor prepared otherwise",
            Self::Invalid => "the saved state holds a value the processor never keeps",
        })
    }
}

impl std::error::Error for StateError {}

/// How much of an initial state a recursive processor may still hold after its history
/// ([`Processor::history_samples`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SettlingHorizon {
    /// e^-32, below the rounding of the samples: for exports and whatever must repeat.
    #[default]
    Exact,
    /// e^-14, 122 dB down: for live preview, with less than half of the history.
    Live,
}

impl SettlingHorizon {
    pub(crate) const fn time_constants(self) -> f64 {
        match self {
            Self::Exact => 32.0,
            Self::Live => 14.0,
        }
    }
}

/// Stateful DSP unit whose process method performs no allocation or locking.
pub trait Processor: Send {
    /// Configures non-real-time state before processing begins.
    fn prepare(&mut self, sample_rate: u32, max_block: usize);

    /// Processes planar channel slices supplied by the host.
    ///
    /// A processor with one input per output writes every sample of each output that has an
    /// input, up to the shortest, since a [`crate::ProcessorChain`] feeds it to the next node.
    fn process(&mut self, ctx: &ProcessCtx, inputs: &[&[f32]], outputs: &mut [&mut [f32]]);

    /// Input channels read per output channel: 1 for an effect, 2 with a second bus (sidechain or
    /// crossfade). A [`crate::ProcessorChain`] supplies a second bus as a key.
    fn inputs_per_output(&self) -> usize {
        1
    }

    /// How many values [`Self::control`] takes; 0 for a processor with nothing to retune.
    fn control_params(&self) -> usize {
        0
    }

    /// Retunes for the next [`Self::process`] call without clearing signal history: that block
    /// starts `span.phase` samples into a control interval and moves from the interval's first
    /// settings toward its last. Each value is clamped as the constructor clamps it. A steady
    /// span of the values already in effect changes nothing; a span of fewer values than
    /// [`Self::control_params`] is ignored.
    fn control(&mut self, _span: &crate::ControlSpan<'_>) {}

    /// Clears signal history without changing authored parameters.
    fn reset(&mut self);

    /// Algorithmic delay that the graph host must compensate.
    fn latency_samples(&self) -> u32 {
        0
    }

    /// Additional source history for a cold seek, excluding algorithmic delay. For recursive
    /// processors this approximates uninterrupted playback, as closely as `horizon` says, rather
    /// than matching it bit for bit.
    fn history_samples(&self, _horizon: SettlingHorizon) -> u32 {
        0
    }

    /// Serializes history at an offline chunk boundary.
    fn save_state(&self) -> StateBlob;

    /// Restores history saved by a processor of the same type and preparation, atomically.
    ///
    /// A processor's own saved state must always load, since [`crate::ProcessorChain`] relies on
    /// it to roll back.
    ///
    /// # Errors
    /// Returns [`StateError`], leaving the processor unchanged.
    fn load_state(&mut self, state: &StateBlob) -> Result<(), StateError>;
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn settling_samples(coefficient: f64, horizon: SettlingHorizon) -> u32 {
    if coefficient <= 0.0 {
        0
    } else if coefficient >= 1.0 || !coefficient.is_finite() {
        u32::MAX
    } else {
        libm::ceil(-horizon.time_constants() / libm::log(coefficient)) as u32
    }
}
