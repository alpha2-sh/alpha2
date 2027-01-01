//! Project-driven audio mixing, effects, bus routing, and master limiting.

use std::collections::HashMap;

use alpha2_audio::{
    ChannelLayout, LoudnessMeter, LoudnessReport, PeakLimiter, Processor, ProcessorChain,
    SettlingHorizon,
};
#[cfg(test)]
pub(in crate::audio) use alpha2_audio::{ProcessCtx, TransportState};
use alpha2_eval::AudioSpanScratch;
#[cfg(test)]
pub(in crate::audio) use alpha2_eval::sample_scalar;
#[cfg(test)]
pub(in crate::audio) use alpha2_media::AudioBlockProvider;
use alpha2_media::{AudioBlock, SourceId, SpeakerLayout};
#[cfg(not(test))]
use alpha2_model::AudioEffect;
use alpha2_model::{Animated, AudioNodeRef, ClipId, MasterAudio, TrackId};
#[cfg(test)]
pub(in crate::audio) use alpha2_model::{AudioEffect, LoopMode, MAX_GAIN, TimeMap};
#[cfg(test)]
pub(in crate::audio) use alpha2_time::TICKS_PER_SECOND;
use alpha2_time::{MediaTime, TimeRange};

use crate::{AudioMisfit, EngineError, EngineProject};

mod chain;
mod checkpoint;
mod control;
mod curve_read;
mod edge;
mod envelope;
mod graph;
mod graph_key;
mod mix;
mod resample;
mod settling;
mod stretch_read;

pub(in crate::audio) use chain::{
    ChainLayout, Histories, Settling, Stages, assign_leads, buffers, clip_slots, master_chain_of,
    push_effects, slots_by_clip, stage_leads,
};
pub use checkpoint::AudioCheckpoint;
pub(in crate::audio) use control::ChainControl;
use edge::{AfterFader, DelayedTap, ENVELOPE_PLANES, Edge, Input, KeyInput};
#[cfg(test)]
pub(in crate::audio) use envelope::{
    BUS_PLANES_CLEARED, BUS_PLANES_SUMMED, ENVELOPE_POINTS, LANES_FILLED,
};
pub(in crate::audio) use envelope::{constant_value, earliest, fill_envelope, pan_gains};
use graph::{Format, MasterChain, MixGraph};
use graph_key::GraphKey;
#[cfg(test)]
pub(in crate::audio) use resample::tick_cursor;
pub(in crate::audio) use resample::{
    SourceMap, SourcePlanes, checked_ticks_at, filtered, filtered_sample, merge_need, mixed_sample,
    sample_at_or_after, source_requests, ticks_at, ticks_at_or_after, wrap_fade,
};
pub use settling::AudioSettling;
use stretch_read::{Part, Searched, StretchReaders};

/// Cap on cached interpolation weights for a retimed read (256 KiB).
const MAX_CACHED_WEIGHTS: usize = 1 << 15;

/// Largest block a renderer will mix in one call.
pub const MAX_AUDIO_BLOCK: usize = 8_192;

// The model counts a clip's effects as built from a margin before its lookahead. That margin must
// hold one largest block at the lowest rate plus the rounding at each clip end and chain lookahead.
const _: () = {
    let rate = *alpha2_model::SAMPLE_RATE_RANGE.start() as usize;
    let samples = MAX_AUDIO_BLOCK + 2 + alpha2_model::MAX_CHAIN_EFFECTS;
    assert!(
        samples * 1_000 <= alpha2_model::AUDIO_EFFECT_STATE_MARGIN_MS as usize * rate,
        "AUDIO_EFFECT_STATE_MARGIN_MS must hold a largest block at the lowest rate"
    );
};

/// Longest a stage replays to settle before a seek target, in seconds.
///
/// A recursive effect's settling horizon is unbounded as it nears infinite memory, so each
/// stage's lead is capped here. A seek replays at most this much audio plus the graph's lookahead;
/// a stage with a longer horizon only approximates its settled state.
pub const MAX_SETTLING_SECONDS: u32 = 30;

/// What [`AudioRenderer::render`] does with a block that does not start
/// where the previous one ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AudioContinuity {
    /// Every such block resets the renderer and replays the settling history before it, so it
    /// mixes what a fresh renderer would. Use for exports, loudness measurement, and any output
    /// that must repeat.
    #[default]
    Exact,
    /// For live preview only. A block starting within [`AudioRenderer::max_block`] samples of
    /// where the previous one ended continues from that state without a reset or replay, so a
    /// small step costs one block instead of up to [`MAX_SETTLING_SECONDS`] of replay. The result
    /// differs from a fresh renderer's but is still determined by the blocks asked for, in order.
    /// Longer jumps, and the first block after a reset, are mixed as a fresh renderer with the same
    /// [`SettlingHorizon`] would.
    ContinueSmallGaps,
}

/// Outcome of mixing one block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioRenderStatus {
    /// Sample index of the first mixed sample.
    pub start_sample: i64,
    /// Number of mixed samples per channel.
    pub frames: usize,
    /// Sources an audible clip needed but the provider could not supply.
    ///
    /// Those clips contributed silence and the block was not metered. Decode them and render the
    /// block again. With [`AudioRenderer::set_hold_incomplete_blocks`] the whole block was silent,
    /// nothing advanced, and the retry gives the uninterrupted mix; otherwise it gives the mix
    /// after a seek.
    pub missing_sources: Vec<SourceId>,
}

impl AudioRenderStatus {
    /// Returns whether every audible clip was mixed from real samples.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.missing_sources.is_empty()
    }
}

/// A source interval a host decodes before a render reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioNeed {
    /// Source to decode or retrieve.
    pub source_id: SourceId,
    /// The source's audio stream, counted over its audio streams (`AudioProperties::stream`);
    /// `None` is the host's default stream.
    pub stream: Option<u32>,
    /// Half-open source interval in ticks, including interpolation neighbours.
    pub source_range: TimeRange,
}

/// Most taps one renderer holds.
pub const MAX_AUDIO_TAPS: usize = 32;

/// Where a tap reads a track or bus. On the wire `pre_fader` or `post_fader`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TapPoint {
    /// After the effects, before the fader and pan.
    PreFader,
    /// After the fader and pan: what the track or bus puts on its output.
    #[default]
    PostFader,
}

/// A track's or bus's signal that a host reads beside the mix, sample for sample in line with
/// it. On the wire `{ "node": { "track": id }, "tap": "post_fader" }`, `tap` optional.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct AudioTap {
    /// The track or bus.
    pub node: AudioNodeRef,
    /// Where its signal is read; after the fader when absent.
    #[serde(default, rename = "tap")]
    pub point: TapPoint,
}

/// The level of one track, one bus or the master output over one block. Serializes with camel
/// case keys.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeLevels {
    /// The track or bus; `None` is the master output, after the limiter.
    pub node: Option<AudioNodeRef>,
    /// The timeline sample of the first sample measured. A track or bus is measured where it is
    /// mixed, which is ahead of the block by the latency of what follows it.
    pub start_sample: i64,
    /// How many samples were measured.
    pub frames: usize,
    /// The largest sample magnitude of each channel, after the fader and pan. The second is 0 in
    /// a mono render.
    pub peak: [f32; 2],
    /// The root mean square of each channel, after the fader and pan. The squares are added in a
    /// fixed order (sixteen interleaved partial sums, then those in adjacent pairs), so the
    /// value is the same on every platform.
    pub rms: [f32; 2],
}

struct HostTap {
    input: Input,
    planes: [Vec<f32>; 2],
}

struct MixNode {
    id: AudioNodeRef,
    track: Option<TrackId>,
    gain: Animated<f32>,
    pan: Animated<f32>,
    chain: ProcessorChain,
    control: ChainControl,
    keys: Vec<KeyInput>,
    /// The bus's samples for the block, valid only while [`Self::live`].
    output: [Vec<f32>; 2],
    after_fader: [Vec<f32>; 2],
    after_fader_use: AfterFader,
    delayed_taps: Vec<DelayedTap>,
    /// Whether `output` holds this block's samples. Otherwise it is stale and is cleared only when
    /// a stage reads or adds to it ([`Self::make_live`]).
    live: bool,
    ahead_of_output: i64,
    /// Samples the bus chain delays its input by.
    latency: i64,
    /// One slot per clip on the track, in the track's order.
    clips: Vec<ClipSlot>,
    /// How long before a seek target the bus chain must run to settle (see [`Leads`]).
    chain_lead: i64,
    processed: bool,
    inputs: Vec<Input>,
    outputs: Vec<usize>,
}

impl MixNode {
    /// Clears the first `frames` samples of `output` unless something already wrote the block.
    fn make_live(&mut self, channels: usize, frames: usize) {
        if self.live {
            return;
        }
        for plane in self.output.iter_mut().take(channels) {
            plane[..frames].fill(0.0);
        }
        self.live = true;
        #[cfg(test)]
        BUS_PLANES_CLEARED.set(BUS_PLANES_CLEARED.get() + channels);
    }
}

struct ClipSlot {
    id: ClipId,
    chain_at: usize,
    chain: Option<ClipChain>,
}

/// A clip's own effect chain.
///
/// Processors exist only while the clip sounds (see [`AudioRenderer::keep_mixed_chains`]), so
/// renderer state is bounded by the clips one block mixes
/// ([`alpha2_model::Project::audio_effect_load`]), not by the whole timeline.
struct ClipChain {
    effects: Vec<AudioEffect>,
    chain: Option<(ProcessorChain, ChainControl)>,
    /// The block that last ran the chain.
    ran_in: u64,
    /// Samples the chain delays its input by.
    latency: i64,
    /// Samples the chain's nodes need to settle, excluding their delay.
    histories: Histories,
    /// Input position the chain continues from; anything else resets it.
    next_input: Option<i64>,
    /// How long before a seek target the chain must run to settle.
    lead: i64,
}

/// Mixes a project's audio tracks into one project-rate block.
pub struct AudioRenderer {
    layout: ChannelLayout,
    sample_rate: u32,
    max_block: usize,
    nodes: Vec<MixNode>,
    track_count: usize,
    edges: Vec<Edge>,
    nodes_sources_first: Vec<usize>,
    master_inputs: Vec<Input>,
    master_keys: Vec<KeyInput>,
    nodes_with_delayed_taps: Vec<usize>,
    /// Buses by track ID, for clips evaluated from a different snapshot than the renderer's.
    bus_of_track: HashMap<TrackId, usize>,
    /// Clip slots by clip ID, `(bus, position)`, for the same case.
    slot_of_clip: HashMap<ClipId, (usize, usize)>,
    span_scratch: AudioSpanScratch,
    master_chain: ProcessorChain,
    master_control: ChainControl,
    /// Samples the master chain delays its input by.
    master_latency: i64,
    /// The longest latency from any clip's source to the output.
    lookahead: i64,
    horizon: SettlingHorizon,
    /// Settling history beyond latency compensation: the longest lead of any stage.
    history: i64,
    /// How long before a seek target the master chain must run to settle.
    master_lead: i64,
    /// The same for the limiter.
    limiter_lead: i64,
    /// Distinct stage leads, longest first; a replay cuts its blocks at these so each stage starts
    /// at its own sample whatever the block size (see [`Self::replay_frames`]).
    stage_leads: Vec<i64>,
    master: MasterAudio,
    graph: GraphKey,
    limiter: Option<PeakLimiter>,
    /// Loudness normalization gain, between the master gain and the limiter. 1.0 unless set.
    normalization_gain: f32,
    hold_incomplete: bool,
    continuity: AudioContinuity,
    /// Measures what reaches the limiter, when metering is on.
    meter: Option<LoudnessMeter>,
    /// Measures the output after the limiter, when output metering is on.
    output_meter: Option<LoudnessMeter>,
    clip_a: [Vec<f32>; 2],
    clip_b: [Vec<f32>; 2],
    bus_in: [Vec<f32>; 2],
    mix: [Vec<f32>; 2],
    output: [Vec<f32>; 2],
    /// Per-sample gain and left/right pan weights (see [`fill_envelope`]).
    envelope: [Vec<f32>; ENVELOPE_PLANES],
    /// Where the last successful render ended; `None` before the first.
    next_sample: Option<i64>,
    /// Slots, `(bus, position)`, whose clip chain is built.
    live_chains: Vec<(usize, usize)>,
    blocks_mixed: u64,
    /// Interpolation weights for a retimed read, per position or per repeating fraction.
    weights: Vec<f64>,
    /// Scratch for one fraction's weights while `weights` holds them all.
    phase_weights: Vec<f64>,
    host_taps: Vec<HostTap>,
    measures_levels: bool,
    levels: Vec<NodeLevels>,
    levels_measured: bool,
    /// Pitch-preserving stretch state for clips a block reads.
    stretches: StretchReaders,
    misfit: Option<AudioMisfit>,
    /// The most clip effects, and their delay in ticks, built at once.
    #[cfg(test)]
    most_held: (usize, u64),
    /// Project samples [`Self::read_source`] has read from sources.
    #[cfg(test)]
    samples_read: usize,
}

/// What [`AudioRenderer::fill_clip`] does with a clip's source samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fill {
    /// Reads and resamples them into `clip_a`.
    Samples,
    /// Only checks that `provider` supplies them, as a held render does before mixing.
    Presence,
}

impl AudioRenderer {
    /// Builds every track and master processor for a project snapshot. Clip processors are built
    /// when the clip is first mixed.
    ///
    /// # Errors
    /// Returns [`EngineError::InvalidAudioConfiguration`] for an unsupported
    /// channel count, a zero sample rate, or an oversized block.
    pub fn new(
        snapshot: &EngineProject,
        channels: usize,
        max_block: usize,
    ) -> Result<Self, EngineError> {
        Self::with_taps(snapshot, channels, max_block, &[])
    }

    /// [`Self::new`] with `taps` to read beside the mix ([`Self::tap_channel`]).
    ///
    /// # Errors
    /// As [`Self::new`], and [`EngineError::InvalidAudioConfiguration`] for a tap of a track or
    /// bus the project lacks or for more than [`MAX_AUDIO_TAPS`].
    pub fn with_taps(
        snapshot: &EngineProject,
        channels: usize,
        max_block: usize,
        taps: &[AudioTap],
    ) -> Result<Self, EngineError> {
        let layout =
            ChannelLayout::from_channels(channels).ok_or(EngineError::InvalidAudioConfiguration)?;
        let project = snapshot.project();
        let sample_rate = project.settings.sample_rate;
        if sample_rate == 0 || max_block == 0 || max_block > MAX_AUDIO_BLOCK {
            return Err(EngineError::InvalidAudioConfiguration);
        }

        let (master_chain, master_layout, master_control) =
            master_chain_of(&project.audio, layout, sample_rate, max_block);
        let limiter = project.audio.limiter.map(|limiter| {
            let mut peak = PeakLimiter::new(limiter.threshold, limiter.release_ms);
            peak.prepare(sample_rate, max_block);
            peak
        });
        let master_latency = i64::from(master_chain.latency_samples());
        let mut graph = MixGraph::new(
            snapshot,
            Format {
                layout,
                sample_rate,
                max_block,
            },
            &MasterChain {
                chain: &master_chain,
                layout: &master_layout,
            },
            taps,
        )?;
        let host_taps = std::mem::take(&mut graph.host_taps)
            .into_iter()
            .map(|input| HostTap {
                input,
                planes: buffers(max_block),
            })
            .collect();
        let slot_of_clip = slots_by_clip(&graph.nodes);
        let lookahead = graph.longest_read_lead(master_latency);

        let mut renderer = Self {
            layout,
            sample_rate,
            max_block,
            nodes: graph.nodes,
            track_count: graph.track_count,
            edges: graph.edges,
            nodes_sources_first: graph.nodes_sources_first,
            master_inputs: graph.master_inputs,
            master_keys: graph.master_keys,
            nodes_with_delayed_taps: graph.nodes_with_delayed_taps,
            bus_of_track: graph.node_of_track,
            slot_of_clip,
            span_scratch: AudioSpanScratch::default(),
            master_chain,
            master_control,
            master_latency,
            lookahead,
            horizon: SettlingHorizon::Exact,
            history: 0,
            master_lead: 0,
            limiter_lead: 0,
            stage_leads: Vec::new(),
            master: project.audio.clone(),
            graph: GraphKey::of(snapshot),
            limiter,
            normalization_gain: 1.0,
            hold_incomplete: false,
            continuity: AudioContinuity::Exact,
            meter: None,
            output_meter: None,
            clip_a: buffers(max_block),
            clip_b: buffers(max_block),
            bus_in: buffers(max_block),
            mix: buffers(max_block),
            output: buffers(max_block),
            envelope: std::array::from_fn(|_| vec![0.0; max_block]),
            next_sample: None,
            live_chains: Vec::new(),
            blocks_mixed: 0,
            weights: Vec::new(),
            phase_weights: Vec::new(),
            stretches: StretchReaders::new(sample_rate, layout.channels()),
            misfit: None,
            host_taps,
            measures_levels: false,
            levels: Vec::new(),
            levels_measured: false,
            #[cfg(test)]
            most_held: (0, 0),
            #[cfg(test)]
            samples_read: 0,
        };
        renderer.assign_leads();
        Ok(renderer)
    }

    fn assign_leads(&mut self) {
        let settling = Settling {
            longest_lead: i64::from(self.sample_rate) * i64::from(MAX_SETTLING_SECONDS),
            horizon: self.horizon,
        };
        let limiter = self.limiter.as_ref();
        self.limiter_lead = settling.lead(
            0,
            limiter.map_or(0, |limiter| limiter.history_samples(self.horizon)),
        );
        let master = self.master_chain.history_samples(self.horizon);
        self.master_lead = settling.lead(self.limiter_lead, master);
        self.history = assign_leads(
            &mut self.nodes,
            (&self.edges, &self.nodes_sources_first),
            self.master_lead,
            settling,
        )
        .max(self.master_lead);
        self.stage_leads = stage_leads(&self.nodes, self.master_lead, self.limiter_lead);
    }

    /// Replaces the taps with `taps` of `snapshot` and resets the renderer: the next block is
    /// what a renderer built with them mixes. Taps do not change the mix. An unmuted tapped
    /// track or bus is mixed whatever is soloed, taking every unmuted input; a muted one taps
    /// silence.
    ///
    /// # Errors
    /// Returns [`EngineError::InvalidAudioConfiguration`] for a tap of a track or bus the
    /// project lacks or for more than [`MAX_AUDIO_TAPS`], and leaves the renderer as it was.
    pub fn set_taps(
        &mut self,
        snapshot: &EngineProject,
        taps: &[AudioTap],
    ) -> Result<(), EngineError> {
        let mut rebuilt = Self::with_taps(snapshot, self.layout.channels(), self.max_block, taps)?;
        rebuilt.normalization_gain = self.normalization_gain;
        rebuilt.hold_incomplete = self.hold_incomplete;
        rebuilt.continuity = self.continuity;
        rebuilt.set_settling_horizon(self.horizon);
        rebuilt.meter = self.meter.take();
        rebuilt.output_meter = self.output_meter.take();
        rebuilt.set_levels(self.measures_levels);
        *self = rebuilt;
        Ok(())
    }

    /// Mixes `snapshot` from the next block on with every processor's state kept, when its audio
    /// graph is the one the renderer was built for: the same tracks, buses, routing and effects,
    /// the same clips with effects, and faders and pans that move where they moved.
    /// Their values come from `snapshot`. Returns `false` and changes nothing otherwise.
    ///
    /// For live preview: a renderer built for `snapshot` replays its settling history first, so
    /// the two can differ until that history has passed.
    pub fn follow(&mut self, snapshot: &EngineProject) -> bool {
        let project = snapshot.project();
        if GraphKey::of(snapshot) != self.graph {
            return false;
        }
        let (tracks, buses) = self.nodes.split_at_mut(self.track_count);
        for (node, track) in tracks.iter_mut().zip(&project.timeline.tracks) {
            node.gain.clone_from(&track.audio.gain);
            node.pan.clone_from(&track.audio.pan);
        }
        for (node, bus) in buses.iter_mut().zip(&project.audio.buses) {
            node.gain.clone_from(&bus.gain);
            node.pan.clone_from(&bus.pan);
        }
        self.master.gain.clone_from(&project.audio.gain);
        true
    }

    /// How many taps the renderer holds.
    #[must_use]
    pub const fn taps(&self) -> usize {
        self.host_taps.len()
    }

    /// One channel of tap `index` from the most recent render: its samples are those of the
    /// mix's samples at the same positions. Empty for a tap or channel the renderer lacks.
    #[must_use]
    pub fn tap_channel(&self, index: usize, channel: usize) -> &[f32] {
        self.host_taps
            .get(index)
            .and_then(|tap| tap.planes.get(channel))
            .map_or(&[], Vec::as_slice)
    }

    /// Turns the measuring of levels on or off. Levels do not change the mix.
    pub fn set_levels(&mut self, enabled: bool) {
        self.measures_levels = enabled;
        self.levels_measured = false;
        self.levels.clear();
        if enabled {
            let blank = |node: Option<AudioNodeRef>| NodeLevels {
                node,
                start_sample: 0,
                frames: 0,
                peak: [0.0; 2],
                rms: [0.0; 2],
            };
            let mixed = self.nodes.iter().filter(|node| node.processed);
            self.levels
                .extend(mixed.map(|node| blank(Some(node.id.clone()))));
            self.levels.push(blank(None));
        }
    }

    /// The levels of the most recent render: every track and bus that is mixed, tracks first,
    /// then the master. Empty while levels are off, and for a block that missed a source.
    #[must_use]
    pub fn levels(&self) -> &[NodeLevels] {
        if self.levels_measured {
            &self.levels
        } else {
            &[]
        }
    }

    /// Returns the project sample rate every block uses.
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Returns the channel count of every mixed block.
    #[must_use]
    pub const fn channels(&self) -> usize {
        self.layout.channels()
    }

    /// Returns the audio tracks this renderer mixes, in bus order.
    #[must_use]
    pub fn track_ids(&self) -> Vec<&TrackId> {
        self.nodes
            .iter()
            .filter_map(|node| node.track.as_ref())
            .collect()
    }

    /// Returns the largest block this renderer accepts.
    #[must_use]
    pub const fn max_block(&self) -> usize {
        self.max_block
    }

    /// Returns one mixed output channel from the most recent render.
    #[must_use]
    pub fn channel(&self, index: usize) -> &[f32] {
        self.output.get(index).map_or(&[], Vec::as_slice)
    }

    /// How far ahead of a block, in samples, the renderer reads its sources.
    ///
    /// The renderer reads each path's input early by its latency to the output (for example a
    /// compressor's `lookahead_ms`), so the output lines up with the timeline. Use
    /// [`Self::audio_needs`] for source supply, since a cold seek also needs settling history.
    #[must_use]
    pub fn required_lookahead_samples(&self) -> u32 {
        u32::try_from(self.lookahead).unwrap_or(u32::MAX)
    }

    /// The source intervals rendering `frames` samples from `start_sample` reads, for a host to
    /// decode first.
    ///
    /// These are exactly what [`Self::render`] would read from where the renderer stands, including
    /// any settling replay, so a host that holds them needs no margin. A clip that keeps or shifts
    /// its pitch reads less once the blocks before, or [`Self::step_settling`], have searched it.
    /// Overlapping or touching intervals of one source are merged; disjoint ones stay separate.
    ///
    /// # Errors
    /// Returns [`EngineError::InvalidAudioConfiguration`] for a negative start, an empty or
    /// oversized block, or a span that does not fit in ticks, and an evaluation error when the
    /// snapshot cannot be evaluated over a block's span.
    pub fn audio_needs(
        &self,
        snapshot: &EngineProject,
        start_sample: i64,
        frames: usize,
    ) -> Result<Vec<AudioNeed>, EngineError> {
        self.check_block(start_sample, frames)?;
        let mut needs = Vec::new();
        let mut scratch = AudioSpanScratch::default();
        let mut searched = self.stretches.searched();
        if self.continues_at(start_sample).is_none() {
            searched = self.stretches.unread();
            let mut position = self.preroll_start(start_sample)?;
            while position < start_sample {
                let count = self.replay_frames(position, start_sample);
                self.block_needs(
                    snapshot,
                    (searched, Part::Render),
                    position,
                    count,
                    Some(start_sample),
                    &mut scratch,
                    &mut needs,
                )?;
                position += i64::try_from(count).unwrap_or(i64::MAX);
            }
        }
        self.block_needs(
            snapshot,
            (searched, Part::Render),
            start_sample,
            frames,
            None,
            &mut scratch,
            &mut needs,
        )?;
        Ok(needs)
    }

    /// The source intervals the block at `start_sample` reads once playback has reached it, for a
    /// host that opens or decodes sources early.
    ///
    /// Unlike [`Self::audio_needs`] this does not depend on where the renderer stands now: it never
    /// adds the settling replay of a seek, and has all that a clip which keeps or shifts its pitch
    /// could still have to search.
    ///
    /// # Errors
    /// As [`Self::audio_needs`].
    pub fn audio_needs_ahead(
        &self,
        snapshot: &EngineProject,
        start_sample: i64,
        frames: usize,
    ) -> Result<Vec<AudioNeed>, EngineError> {
        self.check_block(start_sample, frames)?;
        let mut needs = Vec::new();
        self.block_needs(
            snapshot,
            (self.stretches.unread(), Part::Render),
            start_sample,
            frames,
            None,
            &mut AudioSpanScratch::default(),
            &mut needs,
        )?;
        Ok(needs)
    }

    /// Adds what one block of [`Self::mix_block`] reads to `needs`.
    #[expect(
        clippy::too_many_arguments,
        reason = "a block is its span and stage, how far its clips are searched and the part to supply"
    )]
    fn block_needs(
        &self,
        snapshot: &EngineProject,
        (searched, part): (Searched<'_>, Part),
        start: i64,
        frames: usize,
        replay_target: Option<i64>,
        scratch: &mut AudioSpanScratch,
        needs: &mut Vec<AudioNeed>,
    ) -> Result<bool, EngineError> {
        let frames_i64 = i64::try_from(frames).map_err(|_| EngineError::OutOfRange)?;
        let stages = Stages {
            target: replay_target,
            block_end: start + frames_i64,
            lookahead: self.lookahead,
        };
        let span = self.block_span(start, frames_i64)?;
        let described = snapshot
            .evaluate_audio_in(span, scratch)
            .map_err(EngineError::Evaluate)?;
        let rate = self.sample_rate;
        let mut to_search = false;
        for clip in described.iter() {
            let Some(read) = self.clip_read(&clip, start, frames, stages) else {
                continue;
            };
            to_search |= source_requests(
                snapshot,
                searched,
                part,
                &clip,
                read.first,
                read.window.content,
                rate,
                |from, to| {
                    let (Some(start), Some(end)) =
                        (checked_ticks_at(from, rate), ticks_at_or_after(to, rate))
                    else {
                        return;
                    };
                    if let Ok(range) =
                        TimeRange::new(MediaTime::from_ticks(start), MediaTime::from_ticks(end))
                    {
                        merge_need(needs, clip.source_id, clip.audio.stream, range);
                    }
                },
            );
        }
        Ok(to_search)
    }

    fn check_block(&self, start_sample: i64, frames: usize) -> Result<(), EngineError> {
        if start_sample < 0 || frames == 0 || frames > self.max_block {
            return Err(EngineError::InvalidAudioConfiguration);
        }
        // Every later position lies inside this span, so nothing below can overflow.
        i64::try_from(frames)
            .ok()
            .and_then(|frames| start_sample.checked_add(frames))
            .and_then(|end| end.checked_add(self.lookahead))
            .and_then(|end| checked_ticks_at(end, self.sample_rate))
            .map(|_| ())
            .ok_or(EngineError::InvalidAudioConfiguration)
    }

    /// Settling history replayed on discontinuities, in samples, excluding latency. At most
    /// [`MAX_SETTLING_SECONDS`].
    #[must_use]
    pub const fn required_history_samples(&self) -> i64 {
        self.history
    }

    fn preroll_start(&self, start: i64) -> Result<i64, EngineError> {
        if start < 0 {
            return Err(EngineError::InvalidAudioConfiguration);
        }
        let history = if self.continues_at(start).is_some() {
            0
        } else {
            self.history
        };
        // Input before timeline zero is silent, so only the latency pre-roll reaches before it.
        Ok(start
            .saturating_sub(history)
            .max(0)
            .saturating_sub(self.lookahead))
    }

    /// Samples the replay before a seek to `target` mixes at `position`. Blocks are cut where a
    /// stage starts, so the replay is the same for every block size.
    fn replay_frames(&self, position: i64, target: i64) -> usize {
        let room = i64::try_from(self.max_block).unwrap_or(i64::MAX);
        let mut end = target.min(position.saturating_add(room));
        // Leads are sorted longest first, so stage starts ascend.
        let begun = self
            .stage_leads
            .partition_point(|&lead| Stages::start(target, lead, self.lookahead) <= position);
        if let Some(&lead) = self.stage_leads.get(begun) {
            end = end.min(Stages::start(target, lead, self.lookahead));
        }
        usize::try_from(end - position).unwrap_or(1)
    }

    /// The step from where the last block ended, when a block at `start` continues it. `None`
    /// when it must reset and replay.
    fn continues_at(&self, start: i64) -> Option<i64> {
        let step = start.checked_sub(self.next_sample?)?;
        let room = i64::try_from(self.max_block).unwrap_or(i64::MAX);
        let joins = self.continuity == AudioContinuity::ContinueSmallGaps && step.abs() <= room;
        (step == 0 || joins).then_some(step)
    }

    /// Shifts every built clip chain's next input by `step` so it carries its state across a
    /// small step.
    fn step_live_chains(&mut self, step: i64) {
        if step == 0 {
            return;
        }
        for &(bus, position) in &self.live_chains {
            if let Some(clip) = self.nodes[bus].clips[position].chain.as_mut() {
                clip.next_input = clip.next_input.and_then(|next| next.checked_add(step));
            }
        }
    }

    /// Sets the [`AudioContinuity`] policy (default [`AudioContinuity::Exact`]). Changing it resets
    /// the renderer.
    pub fn set_continuity(&mut self, continuity: AudioContinuity) {
        if self.continuity != continuity {
            self.reset();
            self.continuity = continuity;
        }
    }

    /// Sets how closely a replay after a jump or a reset settles every stage (default
    /// [`SettlingHorizon::Exact`]). Changing it resets the renderer.
    pub fn set_settling_horizon(&mut self, horizon: SettlingHorizon) {
        if self.horizon != horizon {
            self.reset();
            self.horizon = horizon;
            self.assign_leads();
        }
    }

    /// The horizon [`Self::set_settling_horizon`] last chose.
    #[must_use]
    pub const fn settling_horizon(&self) -> SettlingHorizon {
        self.horizon
    }

    /// The policy [`Self::set_continuity`] last chose.
    #[must_use]
    pub const fn continuity(&self) -> AudioContinuity {
        self.continuity
    }

    /// Clears every processor history without changing authored parameters.
    ///
    /// [`Self::render`] resets on its own at discontinuities. Call this only to start fresh exactly
    /// where the last block ended, such as an export beginning where preview stopped.
    pub fn reset(&mut self) {
        self.next_sample = None;
        // Built chains stay allocated; the next block drops the ones it does not mix.
        for &(bus, position) in &self.live_chains {
            if let Some(clip) = self.nodes[bus].clips[position].chain.as_mut() {
                if let Some((chain, _)) = clip.chain.as_mut() {
                    chain.reset();
                }
                clip.next_input = None;
            }
        }
        for stage in self.stages() {
            stage.clear();
        }
    }

    /// Sets the loudness normalization gain in dB, applied between the master gain and the
    /// limiter. Zero removes it, as does [`Self::set_loudness_metering`].
    ///
    /// # Errors
    /// Returns [`EngineError::InvalidNormalizationGain`] for a non-finite gain or one whose linear
    /// factor is not a normal `f32` (beyond about 760 dB either way).
    pub fn set_normalization_gain_db(&mut self, gain_db: f64) -> Result<(), EngineError> {
        #[allow(clippy::cast_possible_truncation)]
        let gain = libm::pow(10.0, gain_db / 20.0) as f32;
        if !gain_db.is_finite() || !gain.is_normal() {
            return Err(EngineError::InvalidNormalizationGain);
        }
        self.normalization_gain = gain;
        Ok(())
    }

    /// Whether a block missing a source is held: output as silence with nothing advanced, so
    /// rendering it again after the host supplies the source matches an uninterrupted render.
    /// Off by default (live playback); exports turn it on.
    pub const fn set_hold_incomplete_blocks(&mut self, hold: bool) {
        self.hold_incomplete = hold;
    }

    /// Starts (or restarts from empty) measuring the loudness of what reaches the limiter; `false`
    /// stops. Only complete requested blocks are measured, never replayed history.
    ///
    /// Starting removes the normalization gain ([`Self::set_normalization_gain_db`]) so the
    /// authored mix is measured; a gain set afterwards is included.
    ///
    /// # Errors
    /// Returns [`EngineError::InvalidAudioConfiguration`] for an unsupported layout or rate.
    pub fn set_loudness_metering(&mut self, enabled: bool) -> Result<(), EngineError> {
        if enabled {
            self.normalization_gain = 1.0;
        }
        self.meter = if enabled {
            Some(
                LoudnessMeter::new(self.sample_rate, self.layout.channels())
                    .map_err(|_| EngineError::InvalidAudioConfiguration)?,
            )
        } else {
            None
        };
        Ok(())
    }

    /// What the meter has measured, if metering is on.
    #[must_use]
    pub fn loudness_report(&self) -> Option<LoudnessReport> {
        self.meter.as_ref().map(LoudnessMeter::report)
    }

    /// The master limiter's linear threshold, if any. Pass it to
    /// [`alpha2_audio::LoudnessNormalization::plan`] so the planned gain stops short of the limiter.
    #[must_use]
    pub fn limiter_threshold(&self) -> Option<f64> {
        self.master
            .limiter
            .map(|limiter| f64::from(limiter.threshold))
    }

    /// Starts (or restarts from empty) measuring the loudness of the final output, after the
    /// limiter and normalization gain; `false` stops. Unlike [`Self::set_loudness_metering`] it
    /// leaves the gain unchanged.
    ///
    /// # Errors
    /// Returns [`EngineError::InvalidAudioConfiguration`] for an unsupported layout or rate.
    pub fn set_output_loudness_metering(&mut self, enabled: bool) -> Result<(), EngineError> {
        self.output_meter = if enabled {
            Some(
                LoudnessMeter::new(self.sample_rate, self.layout.channels())
                    .map_err(|_| EngineError::InvalidAudioConfiguration)?,
            )
        } else {
            None
        };
        Ok(())
    }

    /// What the output meter has measured, if output metering is on.
    #[must_use]
    pub fn output_loudness_report(&self) -> Option<LoudnessReport> {
        self.output_meter.as_ref().map(LoudnessMeter::report)
    }

    /// Copies the most recent render into an owned block for offline sinks.
    #[must_use]
    pub fn block(&self, status: &AudioRenderStatus) -> AudioBlock {
        AudioBlock {
            start_sample: status.start_sample,
            sample_rate: self.sample_rate,
            speakers: match self.layout {
                ChannelLayout::Mono => SpeakerLayout::MONO,
                ChannelLayout::Stereo => SpeakerLayout::STEREO,
            },
            channels: (0..self.layout.channels())
                .map(|channel| self.output[channel][..status.frames].to_vec())
                .collect(),
        }
    }

    /// Copies tap `index` of the most recent render into an owned block, as [`Self::block`]
    /// copies the mix; `None` for a tap the renderer lacks.
    #[must_use]
    pub fn tap_block(&self, index: usize, status: &AudioRenderStatus) -> Option<AudioBlock> {
        let tap = self.host_taps.get(index)?;
        Some(AudioBlock {
            start_sample: status.start_sample,
            sample_rate: self.sample_rate,
            speakers: match self.layout {
                ChannelLayout::Mono => SpeakerLayout::MONO,
                ChannelLayout::Stereo => SpeakerLayout::STEREO,
            },
            channels: (0..self.layout.channels())
                .map(|channel| tap.planes[channel][..status.frames].to_vec())
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests;
