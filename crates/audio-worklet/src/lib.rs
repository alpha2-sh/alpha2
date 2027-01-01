//! Allocation-free C-ABI wasm processor for an `AudioWorkletProcessor`.
//!
//! The host only touches buffers an instance owns and never passes sample pointers or object
//! addresses. A generation token rejects stale and arbitrary handles.

// The release is built with SIMD (`.cargo/config.toml`); a `RUSTFLAGS` override would silently
// ship a slower module.
#[cfg(all(target_arch = "wasm32", not(target_feature = "simd128")))]
compile_error!(
    "alpha2's wasm modules require WebAssembly SIMD; add `-C target-feature=+simd128` to RUSTFLAGS"
);

#[cfg(test)]
#[allow(unsafe_code)]
mod tests;

mod motion;
mod source;

use motion::{Glide, Motion};
use source::SourceStream;

use alpha2_audio::{
    Biquad, BiquadKind, ChannelLayout, Compressor, CompressorSettings, Controls, Delay, Detector,
    DetectorFilter, Expander, ExpanderSettings, Matrix, PeakLimiter, ProcessCtx, Processor,
    ProcessorChain, SchroederReverb, TransportState,
};
use alpha2_time::{MediaTime, TICKS_PER_SECOND};

const OK: i32 = 0;
const INVALID_HANDLE: i32 = -1;
const INVALID_SHAPE: i32 = -2;
const INVALID_CONFIG: i32 = -3;
/// The lowest `AudioContext` rate in Chrome and Safari (Firefox allows 8 kHz), so no worklet
/// scope is refused.
const MIN_SAMPLE_RATE: u32 = 3_000;
/// The highest rate the engine's audio code accepts.
const MAX_SAMPLE_RATE: u32 = 768_000;
/// Largest block one instance prepares for; render quanta are smaller.
const MAX_FRAMES: usize = 4_096;

const CONFIG_CAPACITY: usize = 4_096;

/// Version accepted by the master-chain configuration decoder.
const CONFIG_VERSION: u32 = 2;

const MAX_NODES: u32 = 256;

/// One master-bus processor and the buffers the host reads and writes.
///
/// `input`, `output`, and `scratch` are planar: channel `c` starts at `c * max_frames`.
struct WorkletProcessor {
    sample_rate: u32,
    max_frames: usize,
    channels: usize,
    input: Vec<f32>,
    output: Vec<f32>,
    scratch: Vec<f32>,
    chain: ProcessorChain,
    /// The nodes [`Self::chain`] was built from.
    effects: Vec<ConfigEffect>,
    limiter: Option<PeakLimiter>,
    /// The threshold and release [`Self::limiter`] was built from.
    limiter_settings: Option<(f32, f32)>,
    gain: Glide,
    motion: Option<Motion>,
    configured: bool,
    played: bool,
    config: Vec<u8>,
    sample_position: i64,
    /// Converts host samples fed at another rate (the project's) to `sample_rate`; `None` when
    /// the host feeds at `sample_rate`.
    source: Option<SourceStream>,
}

impl WorkletProcessor {
    fn new(sample_rate: u32, max_frames: usize, channels: usize) -> Option<Self> {
        if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate)
            || max_frames == 0
            || max_frames > MAX_FRAMES
            || !matches!(channels, 1 | 2)
        {
            return None;
        }
        let samples = max_frames.checked_mul(channels)?;
        let layout = ChannelLayout::from_channels(channels)?;
        let limiter_settings = (1.0, 50.0);
        let mut limiter = PeakLimiter::new(limiter_settings.0, limiter_settings.1);
        limiter.prepare(sample_rate, max_frames);
        let mut chain = ProcessorChain::new(layout);
        chain.prepare(sample_rate, max_frames);
        Some(Self {
            sample_rate,
            max_frames,
            channels,
            input: vec![0.0; samples],
            output: vec![0.0; samples],
            scratch: vec![0.0; samples],
            chain,
            effects: Vec::new(),
            limiter: Some(limiter),
            limiter_settings: Some(limiter_settings),
            gain: Glide::at_rest(1.0),
            motion: None,
            configured: false,
            played: false,
            config: vec![0; CONFIG_CAPACITY],
            sample_position: 0,
            source: None,
        })
    }

    /// Installs the master bus from the host-written configuration region.
    ///
    /// A configuration edits the running master rather than restarting it. The chain is rebuilt
    /// only when its nodes change, and each node of the same kind at the same place keeps its
    /// predecessor's history, as the limiter does. Only a compressor whose lookahead changed
    /// starts empty. The gain and the parameters [`Processor::control`] takes move to their new
    /// values over [`motion::SAMPLES`]; the first configuration, and one before any audio since a
    /// reset, applies at once.
    ///
    /// Runs on the worklet rendering thread between two `process` calls and allocates there,
    /// so hosts send a configuration only when the master bus is edited.
    fn configure(&mut self, length: usize) -> i32 {
        let Some(config) = MasterConfig::decode(&self.config[..length.min(self.config.len())])
        else {
            return INVALID_CONFIG;
        };
        let moves = self.configured && self.played;
        self.configured = true;
        if config.effects != self.effects {
            let Some(layout) = ChannelLayout::from_channels(self.channels) else {
                return INVALID_SHAPE;
            };
            let mut chain = ProcessorChain::new(layout);
            for effect in &config.effects {
                let pushed = match *effect {
                    ConfigEffect::EqBand {
                        kind,
                        frequency_hz,
                        q,
                        gain_db,
                    } => chain.push(Biquad::new(kind, frequency_hz, q, gain_db)),
                    ConfigEffect::Compressor(settings) => chain.push(Compressor::new(settings)),
                    ConfigEffect::Reverb {
                        room_size,
                        damping,
                        mix,
                    } => chain.push(SchroederReverb::new(room_size, damping, mix)),
                    ConfigEffect::Expander(settings) => chain.push(Expander::new(settings)),
                    ConfigEffect::Delay {
                        time_ms,
                        feedback,
                        mix,
                    } => chain.push(Delay::new(time_ms, feedback, mix)),
                    ConfigEffect::Matrix { left, right } => chain.push(Matrix::new(left, right)),
                };
                if pushed.is_err() {
                    return INVALID_CONFIG;
                }
            }
            chain.prepare(self.sample_rate, self.max_frames);
            for (index, (before, after)) in self.effects.iter().zip(&config.effects).enumerate() {
                if core::mem::discriminant(before) != core::mem::discriminant(after) {
                    continue;
                }
                if let Some(state) = self.chain.node_state(index) {
                    // A state the new node refuses leaves it empty, as a new chain's is.
                    let _ = chain.load_node_state(index, &state);
                }
            }
            self.motion = moves
                .then(|| {
                    Motion::between(&self.effects, &config.effects, |node| {
                        let upstream = self.chain.latency_samples() - self.chain.latency_from(node);
                        self.motion.as_ref()?.values(node, upstream)
                    })
                })
                .flatten();
            self.chain = chain;
            self.effects = config.effects;
        }
        if config.limiter != self.limiter_settings {
            let previous = self.limiter.take();
            self.limiter = config.limiter.map(|(threshold, release_ms)| {
                let mut limiter = PeakLimiter::new(threshold, release_ms);
                limiter.prepare(self.sample_rate, self.max_frames);
                if let Some(previous) = &previous {
                    // An envelope a limiter saved always loads into another.
                    let _ = limiter.load_state(&previous.save_state());
                }
                limiter
            });
            self.limiter_settings = config.limiter;
        }
        if moves {
            self.gain.move_to(config.gain);
        } else {
            self.gain = Glide::at_rest(config.gain);
        }
        OK
    }

    /// Whether [`Self::process`] is the identity: unity gain, no limiter, and no effects.
    fn is_transparent(&self) -> bool {
        self.gain.is_unity() && self.limiter.is_none() && self.chain.passes_through()
    }

    /// Runs the master bus over the first `frames` of each input plane and advances the
    /// transport position.
    fn process(&mut self, frames: usize, channels: usize) -> i32 {
        if frames > self.max_frames || channels != self.channels {
            return INVALID_SHAPE;
        }
        self.played = true;
        let ticks = self
            .sample_position
            .saturating_mul(TICKS_PER_SECOND)
            .div_euclid(i64::from(self.sample_rate));
        let ctx = ProcessCtx {
            position: MediaTime::from_ticks(ticks),
            sample_position: self.sample_position,
            sample_rate: self.sample_rate,
            transport: TransportState::Playing,
        };
        let offset = self.max_frames;
        // Engine master order: authored chain, then gain, then ceiling. Non-finite samples play
        // as silence so the chain's history never keeps them, matching the engine mixer.
        for channel in 0..channels {
            let base = channel * offset;
            for index in 0..frames {
                let sample = self.input[base + index];
                self.scratch[base + index] = if sample.is_finite() { sample } else { 0.0 };
            }
        }
        let latency = self.chain.latency_samples();
        let heard = self
            .motion
            .as_ref()
            .filter(|motion| motion.is_heard(latency));
        let (chain_ctx, controls) = match heard {
            Some(motion) => (
                ProcessCtx {
                    sample_position: motion.elapsed(),
                    ..ctx
                },
                motion.controls(),
            ),
            None => (ctx, Controls::default()),
        };
        match channels {
            1 => self.chain.process_controlled(
                &chain_ctx,
                &[&self.scratch[..frames]],
                &[],
                &controls,
                &mut [&mut self.output[..frames]],
            ),
            2 => {
                let (left, right) = self.output.split_at_mut(offset);
                self.chain.process_controlled(
                    &chain_ctx,
                    &[
                        &self.scratch[..frames],
                        &self.scratch[offset..offset + frames],
                    ],
                    &[],
                    &controls,
                    &mut [&mut left[..frames], &mut right[..frames]],
                );
            }
            _ => return INVALID_SHAPE,
        }
        if let Some(motion) = &mut self.motion {
            motion.advance(frames);
        }
        if !self.gain.is_unity() {
            for channel in 0..channels {
                let base = channel * offset;
                self.gain.apply(&mut self.output[base..base + frames]);
            }
            self.gain.advance(frames);
        }
        if let Some(limiter) = self.limiter.as_mut() {
            for channel in 0..channels {
                let base = channel * offset;
                self.scratch[base..base + frames]
                    .copy_from_slice(&self.output[base..base + frames]);
            }
            match channels {
                1 => limiter.process(
                    &ctx,
                    &[&self.scratch[..frames]],
                    &mut [&mut self.output[..frames]],
                ),
                2 => {
                    let (left, right) = self.output.split_at_mut(offset);
                    limiter.process(
                        &ctx,
                        &[
                            &self.scratch[..frames],
                            &self.scratch[offset..offset + frames],
                        ],
                        &mut [&mut left[..frames], &mut right[..frames]],
                    );
                }
                _ => return INVALID_SHAPE,
            }
        }
        self.sample_position = self
            .sample_position
            .saturating_add(i64::try_from(frames).unwrap_or(i64::MAX));
        OK
    }
}

impl ConfigEffect {
    fn control_values(&self) -> Vec<f32> {
        match *self {
            Self::EqBand {
                frequency_hz,
                q,
                gain_db,
                ..
            } => vec![frequency_hz, q, gain_db],
            Self::Compressor(settings) => vec![
                settings.threshold_db,
                settings.ratio,
                settings.knee_db,
                settings.makeup_db,
            ],
            Self::Reverb { mix, .. } => vec![mix],
            Self::Expander(settings) => {
                vec![settings.threshold_db, settings.ratio, settings.range_db]
            }
            Self::Delay { feedback, mix, .. } => vec![feedback, mix],
            Self::Matrix { left, right } => vec![left[0], left[1], right[0], right[1]],
        }
    }

    fn moves_to(&self, next: &Self) -> bool {
        match (self, next) {
            (Self::EqBand { kind: from, .. }, Self::EqBand { kind: to, .. }) => from == to,
            _ => core::mem::discriminant(self) == core::mem::discriminant(next),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum ConfigEffect {
    EqBand {
        kind: BiquadKind,
        frequency_hz: f32,
        q: f32,
        gain_db: f32,
    },
    Compressor(CompressorSettings),
    Reverb {
        room_size: f32,
        damping: f32,
        mix: f32,
    },
    Expander(ExpanderSettings),
    Delay {
        time_ms: f32,
        feedback: f32,
        mix: f32,
    },
    Matrix {
        left: [f32; 2],
        right: [f32; 2],
    },
}

/// A decoded master bus description.
///
/// The wire form is a little-endian record of fixed-width fields so the worklet needs no JSON
/// parser. An unreadable or out-of-range record leaves the previous configuration untouched.
#[derive(Clone, Debug, PartialEq)]
struct MasterConfig {
    gain: f32,
    limiter: Option<(f32, f32)>,
    effects: Vec<ConfigEffect>,
}

struct ConfigCursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> ConfigCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let end = self.at.checked_add(N)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        <[u8; N]>::try_from(slice).ok()
    }

    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|bytes| bytes[0])
    }

    fn u32(&mut self) -> Option<u32> {
        self.take::<4>().map(u32::from_le_bytes)
    }

    fn f32(&mut self) -> Option<f32> {
        let value = self.take::<4>().map(f32::from_le_bytes)?;
        value.is_finite().then_some(value)
    }

    fn band_kind(&mut self) -> Option<BiquadKind> {
        Some(match self.u8()? {
            0 => BiquadKind::Peaking,
            1 => BiquadKind::LowPass,
            2 => BiquadKind::HighPass,
            3 => BiquadKind::LowShelf,
            4 => BiquadKind::HighShelf,
            5 => BiquadKind::Notch,
            6 => BiquadKind::BandPass,
            7 => BiquadKind::AllPass,
            _ => return None,
        })
    }

    fn detector_filter(&mut self) -> Result<Option<DetectorFilter>, Unreadable> {
        let mut fields = || Some((self.u8()?, self.band_kind()?, self.f32()?, self.f32()?));
        match fields().ok_or(Unreadable)? {
            (0, ..) => Ok(None),
            (1, kind, frequency_hz, q) if frequency_hz > 0.0 && q > 0.0 => {
                Ok(Some(DetectorFilter {
                    kind,
                    frequency_hz,
                    q,
                }))
            }
            _ => Err(Unreadable),
        }
    }

    fn eq_band(&mut self) -> Option<ConfigEffect> {
        let kind = self.band_kind()?;
        let frequency_hz = self.f32()?;
        let q = self.f32()?;
        let gain_db = self.f32()?;
        // Same gain bound the filter renders and the model accepts.
        if frequency_hz <= 0.0
            || q <= 0.0
            || !gain_db.is_finite()
            || gain_db.abs() > alpha2_audio::MAX_PEAKING_GAIN_DB
        {
            return None;
        }
        Some(ConfigEffect::EqBand {
            kind,
            frequency_hz,
            q,
            gain_db,
        })
    }

    fn compressor(&mut self) -> Option<ConfigEffect> {
        let threshold_db = self.f32()?;
        let ratio = self.f32()?;
        let attack_ms = self.f32()?;
        let release_ms = self.f32()?;
        let lookahead_ms = self.f32()?;
        let knee_db = self.f32()?;
        let makeup_db = self.f32()?;
        let detector = match self.u8()? {
            0 => Detector::Peak,
            1 => Detector::Rms,
            _ => return None,
        };
        let detector_filter = self.detector_filter().ok()?;
        if ratio < 1.0
            || attack_ms <= 0.0
            || release_ms <= 0.0
            || lookahead_ms < 0.0
            || !(0.0..=alpha2_audio::MAX_KNEE_DB).contains(&knee_db)
            || makeup_db.abs() > alpha2_audio::MAX_MAKEUP_DB
        {
            return None;
        }
        Some(ConfigEffect::Compressor(CompressorSettings {
            threshold_db,
            ratio,
            knee_db,
            makeup_db,
            attack_ms,
            release_ms,
            lookahead_ms,
            detector,
            detector_filter,
        }))
    }

    fn reverb(&mut self) -> Option<ConfigEffect> {
        let room_size = self.f32()?;
        let damping = self.f32()?;
        let mix = self.f32()?;
        let unit = |value: f32| (0.0..=1.0).contains(&value);
        if !unit(room_size) || !unit(damping) || !unit(mix) {
            return None;
        }
        Some(ConfigEffect::Reverb {
            room_size,
            damping,
            mix,
        })
    }

    fn expander(&mut self) -> Option<ConfigEffect> {
        let threshold_db = self.f32()?;
        let ratio = self.f32()?;
        let range_db = self.f32()?;
        let attack_ms = self.f32()?;
        let hold_ms = self.f32()?;
        let release_ms = self.f32()?;
        let lookahead_ms = self.f32()?;
        let detector_filter = self.detector_filter().ok()?;
        if ratio < 1.0
            || !(0.0..=alpha2_audio::MAX_EXPANDER_RANGE_DB).contains(&range_db)
            || attack_ms <= 0.0
            || !(0.0..=alpha2_audio::MAX_HOLD_MS).contains(&hold_ms)
            || release_ms <= 0.0
            || lookahead_ms < 0.0
        {
            return None;
        }
        Some(ConfigEffect::Expander(ExpanderSettings {
            threshold_db,
            ratio,
            range_db,
            attack_ms,
            hold_ms,
            release_ms,
            lookahead_ms,
            detector_filter,
        }))
    }

    fn delay(&mut self) -> Option<ConfigEffect> {
        let time_ms = self.f32()?;
        let feedback = self.f32()?;
        let mix = self.f32()?;
        if !(1.0..=alpha2_audio::MAX_DELAY_MS).contains(&time_ms)
            || !(0.0..=alpha2_audio::MAX_DELAY_FEEDBACK).contains(&feedback)
            || !(0.0..=1.0).contains(&mix)
        {
            return None;
        }
        Some(ConfigEffect::Delay {
            time_ms,
            feedback,
            mix,
        })
    }

    fn matrix(&mut self) -> Option<ConfigEffect> {
        let gains = [self.f32()?, self.f32()?, self.f32()?, self.f32()?];
        if gains
            .iter()
            .any(|gain| gain.abs() > alpha2_audio::MAX_MATRIX_GAIN)
        {
            return None;
        }
        Some(ConfigEffect::Matrix {
            left: [gains[0], gains[1]],
            right: [gains[2], gains[3]],
        })
    }
}

struct Unreadable;

impl MasterConfig {
    fn decode(bytes: &[u8]) -> Option<Self> {
        let mut cursor = ConfigCursor::new(bytes);
        if cursor.u32()? != CONFIG_VERSION {
            return None;
        }
        let gain = cursor.f32()?;
        if !(0.0..=16.0).contains(&gain) {
            return None;
        }
        let limiter = match cursor.u8()? {
            0 => {
                // Skip the unused pair so the record stays fixed width.
                cursor.f32()?;
                cursor.f32()?;
                None
            }
            1 => {
                let threshold = cursor.f32()?;
                let release_ms = cursor.f32()?;
                if threshold <= 0.0 || threshold > 16.0 || release_ms <= 0.0 {
                    return None;
                }
                Some((threshold, release_ms))
            }
            _ => return None,
        };
        let count = cursor.u32()?;
        if count > MAX_NODES {
            return None;
        }
        let mut effects = Vec::with_capacity(count as usize);
        for _ in 0..count {
            effects.push(match cursor.u8()? {
                0 => cursor.eq_band()?,
                1 => cursor.compressor()?,
                2 => cursor.reverb()?,
                3 => cursor.expander()?,
                4 => cursor.delay()?,
                5 => cursor.matrix()?,
                _ => return None,
            });
        }
        Some(Self {
            gain,
            limiter,
            effects,
        })
    }
}

/// The last panic's message, kept for the host to read after the trap. A wasm panic reaches
/// JavaScript as an exception with no message.
mod panic_record {
    use std::cell::{Cell, RefCell};
    use std::sync::Once;

    const CAPACITY: usize = 256;

    thread_local! {
        static MESSAGE: RefCell<[u8; CAPACITY]> = const { RefCell::new([0; CAPACITY]) };
        static LENGTH: Cell<usize> = const { Cell::new(0) };
    }

    /// Records every later panic, then runs the hook that was installed.
    pub fn install() {
        static INSTALLED: Once = Once::new();
        INSTALLED.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                record(&info.to_string());
                previous(info);
            }));
        });
    }

    fn record(message: &str) {
        let mut end = message.len().min(CAPACITY);
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        MESSAGE.with_borrow_mut(|buffer| buffer[..end].copy_from_slice(&message.as_bytes()[..end]));
        LENGTH.set(end);
    }

    pub fn address() -> *const u8 {
        MESSAGE.with_borrow(|buffer| buffer.as_ptr())
    }

    pub fn length() -> usize {
        LENGTH.get()
    }

    #[cfg(test)]
    pub fn message() -> String {
        MESSAGE.with_borrow(|buffer| String::from_utf8_lossy(&buffer[..length()]).into_owned())
    }
}

mod boundary {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::{INVALID_HANDLE, WorkletProcessor};

    struct Instances {
        next_handle: u32,
        live: HashMap<u32, WorkletProcessor>,
    }

    impl Default for Instances {
        fn default() -> Self {
            Self {
                next_handle: 1,
                live: HashMap::new(),
            }
        }
    }

    thread_local! {
        static INSTANCES: RefCell<Instances> = RefCell::new(Instances::default());
    }

    /// Stores `instance` under the next free nonzero handle; 0 when every handle is taken.
    pub fn create(instance: WorkletProcessor) -> u32 {
        INSTANCES.with_borrow_mut(|instances| {
            let start = instances.next_handle;
            let mut handle = start;
            while instances.live.contains_key(&handle) {
                handle = handle.wrapping_add(1).max(1);
                if handle == start {
                    return 0;
                }
            }
            instances.next_handle = handle.wrapping_add(1).max(1);
            instances.live.insert(handle, instance);
            handle
        })
    }

    pub fn with_instance<T>(
        handle: u32,
        operation: impl FnOnce(&mut WorkletProcessor) -> T,
    ) -> Result<T, i32> {
        INSTANCES.with_borrow_mut(|instances| {
            if handle == 0 {
                return Err(INVALID_HANDLE);
            }
            instances
                .live
                .get_mut(&handle)
                .map(operation)
                .ok_or(INVALID_HANDLE)
        })
    }

    pub fn destroy(handle: u32) -> i32 {
        INSTANCES.with_borrow_mut(|instances| {
            if handle == 0 || instances.live.remove(&handle).is_none() {
                return INVALID_HANDLE;
            }
            super::OK
        })
    }
}

/// Creates one processor and returns an opaque nonzero handle, or 0 for a sample rate outside
/// 3 to 768 kHz, a block size of 0 or above 4096 frames, or a channel count other than 1 or 2.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_create(sample_rate: u32, max_frames: u32, channels: u32) -> u32 {
    panic_record::install();
    let Some(instance) = WorkletProcessor::new(sample_rate, max_frames as usize, channels as usize)
    else {
        return 0;
    };
    boundary::create(instance)
}

/// Returns the planar input buffer address in wasm linear memory.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_input(handle: u32) -> *mut f32 {
    boundary::with_instance(handle, |instance| instance.input.as_mut_ptr())
        .unwrap_or(core::ptr::null_mut())
}

/// Returns the planar output buffer address in wasm linear memory.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_output(handle: u32) -> *mut f32 {
    boundary::with_instance(handle, |instance| instance.output.as_mut_ptr())
        .unwrap_or(core::ptr::null_mut())
}

/// Returns the prepared planar stride in frames for one channel.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_frames(handle: u32) -> u32 {
    boundary::with_instance(handle, |instance| {
        u32::try_from(instance.max_frames).unwrap_or(0)
    })
    .unwrap_or(0)
}

/// Returns the number of planar input and output channels.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_channels(handle: u32) -> u32 {
    boundary::with_instance(handle, |instance| {
        u32::try_from(instance.channels).unwrap_or(0)
    })
    .unwrap_or(0)
}

/// Processes at most the prepared number of frames without allocation or locks.
///
/// Returns `OK`, `INVALID_HANDLE`, or `INVALID_SHAPE` for more frames than prepared or a
/// channel count other than the instance's.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_process(handle: u32, frames: u32, channels: u32) -> i32 {
    boundary::with_instance(handle, |instance| {
        instance.process(frames as usize, channels as usize)
    })
    .unwrap_or(INVALID_HANDLE)
}

/// Returns 1 when processing is the identity (unity gain, no limiter, no effects), else 0
/// (including for an invalid handle).
///
/// The host may then copy input to output itself and skip [`alpha2_worklet_process`] until
/// the next configuration, which moves from there as after a processed block. Skipped blocks do
/// not advance the transport position, which no installable effect reads.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_transparent(handle: u32) -> u32 {
    boundary::with_instance(handle, |instance| {
        let transparent = instance.is_transparent();
        instance.played |= transparent;
        u32::from(transparent)
    })
    .unwrap_or(0)
}

/// Returns the master bus delay in samples: the sum of its compressors' lookahead, or 0 (also
/// for an invalid handle). Changes only with a configuration.
///
/// The engine reads each path's input early by its latency, but a live worklet cannot, so its
/// output is this much late and a host clock subtracts it.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_latency(handle: u32) -> u32 {
    boundary::with_instance(handle, |instance| instance.chain.latency_samples()).unwrap_or(0)
}

/// Sets the rate of samples the host feeds through [`alpha2_worklet_source`] (the project
/// rate). At a rate other than the instance's, [`alpha2_worklet_resample`] converts them with
/// the engine's band-limited converter; at the instance's rate the source region goes away.
///
/// Builds the converter's coefficients, so call it before the node plays. Returns `OK`,
/// `INVALID_HANDLE`, or `INVALID_CONFIG` for a rate the converter cannot take (zero, above
/// 768 kHz, or more than 8192 times the instance's).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_set_source_rate(handle: u32, source_rate: u32) -> i32 {
    boundary::with_instance(handle, |instance| {
        if source_rate == instance.sample_rate {
            instance.source = None;
            return OK;
        }
        match SourceStream::new(
            source_rate,
            instance.sample_rate,
            instance.channels,
            instance.max_frames,
        ) {
            Some(stream) => {
                instance.source = Some(stream);
                OK
            }
            None => INVALID_CONFIG,
        }
    })
    .unwrap_or(INVALID_HANDLE)
}

/// Returns the planar region the host writes source samples into before
/// [`alpha2_worklet_resample`], channel `c` at `c * alpha2_worklet_source_frames(handle)`.
/// Null when there is no conversion or for an invalid handle.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_source(handle: u32) -> *mut f32 {
    boundary::with_instance(handle, |instance| {
        instance
            .source
            .as_mut()
            .map_or(core::ptr::null_mut(), |source| source.append().as_mut_ptr())
    })
    .unwrap_or(core::ptr::null_mut())
}

/// Returns the per-channel stride of [`alpha2_worklet_source`]'s planes in samples; 0 when
/// there is no conversion or for an invalid handle.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_source_frames(handle: u32) -> u32 {
    boundary::with_instance(handle, |instance| {
        instance.source.as_ref().map_or(0, |source| {
            u32::try_from(source.append_frames()).unwrap_or(0)
        })
    })
    .unwrap_or(0)
}

/// Returns how many source samples per channel to write before the next
/// [`alpha2_worklet_resample`] of `frames` outputs; 0 when there is no conversion, for more
/// frames than prepared, or for an invalid handle.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_source_need(handle: u32, frames: u32) -> u32 {
    boundary::with_instance(handle, |instance| {
        let frames = frames as usize;
        match instance.source.as_ref() {
            Some(source) if frames <= instance.max_frames => {
                u32::try_from(source.need(frames)).unwrap_or(0)
            }
            _ => 0,
        }
    })
    .unwrap_or(0)
}

/// Returns the conversion delay in instance samples (16 at most rates), because an output
/// needs source samples past its own position. 0 when there is no conversion or for an invalid
/// handle. A host clock adds it to [`alpha2_worklet_latency`].
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_source_latency(handle: u32) -> u32 {
    boundary::with_instance(handle, |instance| {
        instance
            .source
            .as_ref()
            .map_or(0, SourceStream::delay_target_samples)
    })
    .unwrap_or(0)
}

/// Takes the first `written` samples of each [`alpha2_worklet_source`] plane (as
/// [`alpha2_worklet_source_need`] asked) and writes the next `frames` converted samples into
/// the input planes. Allocates nothing.
///
/// Returns `OK`, `INVALID_HANDLE`, `INVALID_CONFIG` when there is no conversion, or
/// `INVALID_SHAPE` for more frames than prepared or more samples than the region holds.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_resample(handle: u32, written: u32, frames: u32) -> i32 {
    boundary::with_instance(handle, |instance| {
        let stride = instance.max_frames;
        let Some(source) = instance.source.as_mut() else {
            return INVALID_CONFIG;
        };
        if source.convert(
            written as usize,
            frames as usize,
            &mut instance.input,
            stride,
        ) {
            OK
        } else {
            INVALID_SHAPE
        }
    })
    .unwrap_or(INVALID_HANDLE)
}

/// Returns the host-writable configuration region in wasm linear memory. The host writes at
/// most [`alpha2_worklet_config_capacity`] bytes there, then calls [`alpha2_worklet_configure`].
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_config_buffer(handle: u32) -> *mut u8 {
    boundary::with_instance(handle, |instance| instance.config.as_mut_ptr())
        .unwrap_or(core::ptr::null_mut())
}

/// Returns the configuration region's capacity in bytes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_config_capacity() -> u32 {
    u32::try_from(CONFIG_CAPACITY).unwrap_or(u32::MAX)
}

/// Installs the master bus from the configuration region, keeping the running chain's history
/// where the edit allows.
///
/// Returns `INVALID_CONFIG` and keeps the previous chain when the record is unreadable, so a
/// bad message never silences a running graph.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_configure(handle: u32, length: u32) -> i32 {
    boundary::with_instance(handle, |instance| instance.configure(length as usize))
        .unwrap_or(INVALID_HANDLE)
}

/// Resets transport position and DSP history, including the conversion; the next fed sample is
/// the stream's first.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_reset(handle: u32) -> i32 {
    boundary::with_instance(handle, |instance| {
        instance.sample_position = 0;
        instance.played = false;
        instance.gain.settle();
        if let Some(motion) = &mut instance.motion {
            motion.settle();
        }
        instance.chain.reset();
        if let Some(limiter) = instance.limiter.as_mut() {
            limiter.reset();
        }
        instance.input.fill(0.0);
        instance.output.fill(0.0);
        if let Some(source) = instance.source.as_mut() {
            source.reset();
        }
        OK
    })
    .unwrap_or(INVALID_HANDLE)
}

/// Address of the last panic's UTF-8 message in wasm linear memory, empty until something
/// panics. After a trap the host reads [`alpha2_worklet_panic_length`] bytes here.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_panic_message() -> *const u8 {
    panic_record::address()
}

/// Byte length of the last panic's message.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_panic_length() -> u32 {
    u32::try_from(panic_record::length()).unwrap_or(0)
}

/// Destroys a generation handle exactly once.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_worklet_destroy(handle: u32) -> i32 {
    boundary::destroy(handle)
}
