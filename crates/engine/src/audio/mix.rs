use alpha2_audio::{ProcessCtx, Processor, ProcessorChain, TransportState};
use alpha2_eval::{ActiveAudioClip, JoinedSound, SampleContext, next_knot, sample_scalar};
use alpha2_media::{AudioBlockProvider, SourceId};
#[cfg(test)]
use alpha2_model::AudioEffect;
use alpha2_model::{ClipId, MAX_GAIN};
use alpha2_time::{MediaTime, TimeRange};

use crate::{EngineError, EngineProject};

use super::chain::{Stages, clip_processors, process_block};
use super::control::ChainControl;
use super::edge::{self, BlockRun};
use super::envelope::{
    constant_value, earliest, fade_gain, fades_reach, fill_envelope, next_fade_edge, pan_gains,
};
use super::resample::{ClipRead, ClipWindow, checked_ticks_at, sample_at_or_after, ticks_at};
use super::{AudioRenderStatus, AudioRenderer, ClipChain, Fill};

#[derive(Clone, Copy)]
struct ChainRun {
    latency: i64,
    goes_on_from: bool,
    goes_on_until: Option<MediaTime>,
}

impl AudioRenderer {
    /// Mixes `frames` samples starting at an absolute project-rate sample index.
    ///
    /// Discontinuous blocks (see [`super::AudioContinuity`]) reset processors and replay the
    /// settling horizon from [`Self::audio_needs`] (capped at [`super::MAX_SETTLING_SECONDS`])
    /// per stage.
    ///
    /// # Errors
    /// Returns [`EngineError::InvalidAudioConfiguration`] for a negative start, oversized block,
    /// or tick overflow, or an evaluation error for the block span.
    pub fn render(
        &mut self,
        snapshot: &EngineProject,
        start_sample: i64,
        frames: usize,
        provider: &dyn AudioBlockProvider,
        transport: TransportState,
    ) -> Result<AudioRenderStatus, EngineError> {
        self.check_block(start_sample, frames)?;
        self.levels_measured = false;
        let end_sample = start_sample + i64::try_from(frames).unwrap_or(i64::MAX);
        if self.hold_incomplete {
            let missing_sources = self.unready_sources(snapshot, start_sample, frames, provider)?;
            if !missing_sources.is_empty() {
                for channel in 0..self.layout.channels() {
                    self.output[channel][..frames].fill(0.0);
                }
                for tap in &mut self.host_taps {
                    for plane in tap.planes.iter_mut().take(self.layout.channels()) {
                        plane[..frames].fill(0.0);
                    }
                }
                return Ok(AudioRenderStatus {
                    start_sample,
                    frames,
                    missing_sources,
                });
            }
        }
        let mut missing_sources: Vec<SourceId> = Vec::new();
        if let Some(step) = self.continues_at(start_sample) {
            self.step_live_chains(step);
        } else {
            let mut position = self.preroll_start(start_sample)?;
            self.reset();
            self.stretches.take();
            while position < start_sample {
                let count = self.replay_frames(position, start_sample);
                self.mix_block(
                    snapshot,
                    position,
                    count,
                    provider,
                    transport,
                    Some(start_sample),
                    &mut missing_sources,
                )?;
                position += i64::try_from(count).unwrap_or(i64::MAX);
            }
        }
        self.mix_block(
            snapshot,
            start_sample,
            frames,
            provider,
            transport,
            None,
            &mut missing_sources,
        )?;
        self.next_sample = Some(end_sample);

        Ok(AudioRenderStatus {
            start_sample,
            frames,
            missing_sources,
        })
    }

    /// Sources a render of `[start_sample, start_sample + frames)`, pre-roll included, would read
    /// that `provider` lacks. Reads no samples and changes no renderer state.
    fn unready_sources(
        &mut self,
        snapshot: &EngineProject,
        start_sample: i64,
        frames: usize,
        provider: &dyn AudioBlockProvider,
    ) -> Result<Vec<SourceId>, EngineError> {
        if self.continues_at(start_sample).is_some() {
            return self.missing_sources(snapshot, start_sample, start_sample, frames, provider);
        }
        let position = self.preroll_start(start_sample)?;
        let kept = self.stretches.take();
        let missing = self.missing_sources(snapshot, position, start_sample, frames, provider);
        self.stretches.put(kept);
        missing
    }

    fn missing_sources(
        &mut self,
        snapshot: &EngineProject,
        mut position: i64,
        start_sample: i64,
        frames: usize,
        provider: &dyn AudioBlockProvider,
    ) -> Result<Vec<SourceId>, EngineError> {
        let mut missing = Vec::new();
        while position < start_sample {
            let count = self.replay_frames(position, start_sample);
            self.read_block(
                snapshot,
                position,
                count,
                provider,
                Some(start_sample),
                &mut missing,
            )?;
            position += i64::try_from(count).unwrap_or(i64::MAX);
        }
        self.read_block(snapshot, start_sample, frames, provider, None, &mut missing)?;
        Ok(missing)
    }

    /// Adds the sources `provider` lacks for one block of [`Self::mix_block`] to `missing`.
    fn read_block(
        &mut self,
        snapshot: &EngineProject,
        start: i64,
        frames: usize,
        provider: &dyn AudioBlockProvider,
        replay_target: Option<i64>,
        missing: &mut Vec<SourceId>,
    ) -> Result<(), EngineError> {
        let frames_i64 = i64::try_from(frames).map_err(|_| EngineError::OutOfRange)?;
        let stages = Stages {
            target: replay_target,
            block_end: start + frames_i64,
            lookahead: self.lookahead,
        };
        let span = self.block_span(start, frames_i64)?;
        let mut scratch = std::mem::take(&mut self.span_scratch);
        let described = match snapshot.evaluate_audio_in(span, &mut scratch) {
            Ok(described) => described,
            Err(error) => {
                self.span_scratch = scratch;
                return Err(EngineError::Evaluate(error));
            }
        };
        let mut misfit = Ok(());
        for clip in described.iter() {
            let Some(read) = self.clip_read(&clip, start, frames, stages) else {
                continue;
            };
            let complete = match self.fill_clip(snapshot, &clip, &read, provider, Fill::Presence) {
                Ok(complete) => complete,
                Err(error) => {
                    misfit = Err(error);
                    break;
                }
            };
            if !complete && !missing.contains(clip.source_id) {
                missing.push(clip.source_id.clone());
            }
        }
        self.span_scratch = scratch;
        misfit
    }

    /// Mixes output samples `[start, start + frames)` into `output`, carrying processor state
    /// forward.
    ///
    /// Each stage reads ahead by its latency to the output (master input at
    /// `start + master_latency`, each bus and clip chain adding its own), so stage outputs line
    /// up. A replay before a seek to `replay_target` runs only stages whose settling has begun.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn mix_block(
        &mut self,
        snapshot: &EngineProject,
        start: i64,
        frames: usize,
        provider: &dyn AudioBlockProvider,
        transport: TransportState,
        replay_target: Option<i64>,
        missing_sources: &mut Vec<SourceId>,
    ) -> Result<(), EngineError> {
        let channels = self.layout.channels();
        let context = snapshot.sample_context();
        let frames_i64 = i64::try_from(frames).map_err(|_| EngineError::OutOfRange)?;
        let stages = Stages {
            target: replay_target,
            block_end: start + frames_i64,
            lookahead: self.lookahead,
        };
        let span = self.block_span(start, frames_i64)?;
        // Take the scratch out of `self` so the clip loop can still borrow `self` mutably.
        let mut scratch = std::mem::take(&mut self.span_scratch);
        let described = match snapshot.evaluate_audio_in(span, &mut scratch) {
            Ok(described) => described,
            Err(error) => {
                self.span_scratch = scratch;
                return Err(EngineError::Evaluate(error));
            }
        };

        for channel in 0..channels {
            self.mix[channel][..frames].fill(0.0);
        }
        for bus in &mut self.nodes {
            bus.live = false;
        }
        for &node in &self.nodes_with_delayed_taps {
            for tap in &mut self.nodes[node].delayed_taps {
                tap.delayed_this_block = false;
            }
        }

        self.keep_mixed_chains(&described, start, frames, stages);
        let mut complete_block = true;
        let mut misfit = Ok(());
        for clip in described.iter() {
            let clip = &clip;
            let Some(read) = self.clip_read(clip, start, frames, stages) else {
                continue;
            };
            let window = read.window;
            let complete = match self.fill_clip(snapshot, clip, &read, provider, Fill::Samples) {
                Ok(complete) => complete,
                Err(error) => {
                    misfit = Err(error);
                    break;
                }
            };
            complete_block &= complete;
            if !complete && !missing_sources.contains(clip.source_id) {
                missing_sources.push(clip.source_id.clone());
            }
            if let Some(slot) = read.slot {
                self.apply_clip_chain(slot, read.first, transport, window.count, &context);
            }
            self.mix_clip_into_bus(
                clip,
                read.bus,
                read.bus_input,
                window.offset,
                window.count,
                frames,
                &context,
            );
        }
        self.span_scratch = scratch;
        misfit?;
        // Drop stretch readers this block did not use.
        self.stretches.drop_unused(self.blocks_mixed);

        self.mix_tracks_and_buses(start, transport, frames, stages, &context);
        if replay_target.is_none() {
            self.read_host_taps(start, frames, &context);
        }
        if stages.run(self.master_lead) {
            edge::add_inputs(
                &self.master_inputs,
                &self.edges,
                &self.nodes,
                &mut self.mix,
                &mut BlockRun {
                    start,
                    frames,
                    channels,
                    sample_rate: self.sample_rate,
                    envelope: &mut self.envelope,
                    context: &context,
                },
            );
            self.finish_master(
                start,
                start + self.master_latency,
                transport,
                frames,
                stages,
                complete_block,
                &context,
            );
        }
        if self.measures_levels && replay_target.is_none() && complete_block {
            self.measure_levels(start, frames, &context);
        }
        self.blocks_mixed += 1;
        Ok(())
    }

    fn read_host_taps(&mut self, start: i64, frames: usize, context: &SampleContext<'_>) {
        let channels = self.layout.channels();
        for tap in &mut self.host_taps {
            for plane in tap.planes.iter_mut().take(channels) {
                plane[..frames].fill(0.0);
            }
            edge::add_inputs(
                &[tap.input],
                &self.edges,
                &self.nodes,
                &mut tap.planes,
                &mut BlockRun {
                    start,
                    frames,
                    channels,
                    sample_rate: self.sample_rate,
                    envelope: &mut self.envelope,
                    context,
                },
            );
        }
    }

    fn measure_levels(&mut self, start: i64, frames: usize, context: &SampleContext<'_>) {
        let channels = self.layout.channels();
        #[expect(clippy::cast_precision_loss, reason = "a block length")]
        let root_mean = |sum_of_squares: f32| libm::sqrtf(sum_of_squares / frames.max(1) as f32);
        let mixed = self.nodes.iter().filter(|node| node.processed);
        for (node, levels) in mixed.zip(&mut self.levels) {
            let measured = edge::measure_after_fader(
                node,
                &mut BlockRun {
                    start,
                    frames,
                    channels,
                    sample_rate: self.sample_rate,
                    envelope: &mut self.envelope,
                    context,
                },
            );
            levels.start_sample = start + node.ahead_of_output;
            levels.frames = frames;
            levels.peak = measured.peak;
            levels.rms = measured.sum_of_squares.map(root_mean);
        }
        if let Some(master) = self.levels.last_mut() {
            master.start_sample = start;
            master.frames = frames;
            (master.peak, master.rms) = ([0.0; 2], [0.0; 2]);
            for channel in 0..channels {
                let (peak, sum_of_squares) =
                    edge::peak_and_sum_of_squares(&self.output[channel][..frames]);
                master.peak[channel] = peak;
                master.rms[channel] = root_mean(sum_of_squares);
            }
        }
        self.levels_measured = true;
    }

    /// Drops the chain of every clip the block does not mix, before the block builds any, so only
    /// one block's clips hold chains at once. A dropped clip mixed again would start from fresh
    /// state anyway.
    fn keep_mixed_chains(
        &mut self,
        described: &alpha2_eval::AudioSpan<'_, '_>,
        start: i64,
        frames: usize,
        stages: Stages,
    ) {
        let block = self.blocks_mixed;
        for clip in described.iter() {
            let Some((bus, position)) = self
                .clip_read(&clip, start, frames, stages)
                .and_then(|read| read.slot)
            else {
                continue;
            };
            if let Some(chain) = self.nodes[bus].clips[position].chain.as_mut() {
                chain.ran_in = block;
            }
        }
        let buses = &mut self.nodes;
        self.live_chains.retain(|&(bus, position)| {
            let Some(clip) = buses[bus].clips[position].chain.as_mut() else {
                return false;
            };
            if clip.ran_in == block {
                return true;
            }
            clip.chain = None;
            clip.next_input = None;
            false
        });
    }

    fn ctx(&self, sample: i64, transport: TransportState) -> ProcessCtx {
        ProcessCtx {
            position: MediaTime::from_ticks(ticks_at(sample, self.sample_rate)),
            sample_position: sample,
            sample_rate: self.sample_rate,
            transport,
        }
    }

    /// The bus of a clip's track, by track order or, for another snapshot's clip, by track ID.
    fn bus_of(&self, clip: &ActiveAudioClip) -> Option<usize> {
        match self.nodes.get(clip.track_order) {
            Some(bus) if bus.track.as_ref() == Some(clip.track_id) => Some(clip.track_order),
            _ => self.bus_of_track.get(clip.track_id).copied(),
        }
    }

    /// A clip's slot, `(bus, position)`, found as [`Self::bus_of`] finds its bus.
    fn slot_of(&self, clip: &ActiveAudioClip) -> Option<(usize, usize)> {
        let slot = (clip.track_order, clip.clip_order);
        let matches = self
            .nodes
            .get(slot.0)
            .and_then(|bus| bus.clips.get(slot.1))
            .is_some_and(|found| found.id == *clip.clip_id);
        if matches {
            Some(slot)
        } else {
            self.slot_of_clip.get(clip.clip_id).copied()
        }
    }

    fn chain_slot(&self, (bus, position): (usize, usize)) -> (usize, usize) {
        (bus, self.nodes[bus].clips[position].chain_at)
    }

    fn runs_in(&self, clip: &ClipId, slot: (usize, usize)) -> bool {
        self.slot_of_clip
            .get(clip)
            .is_some_and(|&own| self.chain_slot(own) == slot)
    }

    fn clip_chain(&self, (bus, position): (usize, usize)) -> Option<&ClipChain> {
        self.nodes[bus].clips[position].chain.as_ref()
    }

    /// The timeline span evaluated for output samples `[start, start + frames)`, including the
    /// lookahead.
    pub(super) fn block_span(&self, start: i64, frames: i64) -> Result<TimeRange, EngineError> {
        let invalid = EngineError::InvalidAudioConfiguration;
        let span_end = start
            .checked_add(frames)
            .and_then(|end| end.checked_add(self.lookahead))
            .ok_or(invalid.clone())?;
        let start_ticks = checked_ticks_at(start, self.sample_rate).ok_or(invalid.clone())?;
        let end_ticks = checked_ticks_at(span_end, self.sample_rate)
            .zip(start_ticks.checked_add(1))
            .map(|(end, after_start)| end.max(after_start))
            .ok_or(invalid.clone())?;
        TimeRange::new(
            MediaTime::from_ticks(start_ticks),
            MediaTime::from_ticks(end_ticks),
        )
        .map_err(|_| invalid)
    }

    /// Where a block reads a clip, or `None` if it skips it. The mix and [`Self::audio_needs`]
    /// share this so a host is asked for exactly what the mix reads.
    pub(super) fn clip_read(
        &self,
        clip: &ActiveAudioClip,
        start: i64,
        frames: usize,
        stages: Stages,
    ) -> Option<ClipRead> {
        let bus = self.bus_of(clip)?;
        let node = &self.nodes[bus];
        if !clip.audio.is_audible() || !node.processed {
            return None;
        }
        let bus_input = start + node.ahead_of_output + node.latency;
        let slot = self.slot_of(clip).map(|slot| self.chain_slot(slot));
        let chain = slot.and_then(|slot| self.clip_chain(slot));
        let lead = chain.map_or(node.chain_lead, |chain| chain.lead);
        if !stages.run(lead) {
            return None;
        }
        let clip_latency = chain.map_or(0, |chain| chain.latency);
        let chain_input = bus_input + clip_latency;
        let run = ChainRun {
            latency: clip_latency,
            goes_on_from: slot.is_some_and(|slot| {
                clip.joined
                    .and_then(JoinedSound::effects_go_on_from)
                    .is_some_and(|before| self.runs_in(before, slot))
            }),
            goes_on_until: clip
                .joined
                .filter(|joined| {
                    joined
                        .effects_go_on_into()
                        .zip(slot)
                        .is_some_and(|(after, slot)| self.runs_in(after, slot))
                })
                .map(JoinedSound::effects_end),
        };
        let window = self.clip_window(clip, chain_input, frames, run)?;
        Some(ClipRead {
            bus,
            bus_input,
            slot,
            first: chain_input + i64::try_from(window.offset).ok()?,
            window,
        })
    }

    /// The part of a block of chain input that a clip covers, plus the samples that flush its
    /// chain's delay line: the sound of the clips its effects go on into, then silence.
    fn clip_window(
        &self,
        clip: &ActiveAudioClip,
        input: i64,
        frames: usize,
        run: ChainRun,
    ) -> Option<ClipWindow> {
        let first = sample_at_or_after(clip.timeline_range.start().ticks(), self.sample_rate);
        let last = sample_at_or_after(clip.timeline_range.end().ticks(), self.sample_rate);
        let block_end = input.checked_add(i64::try_from(frames).ok()?)?;
        let first = if run.goes_on_from {
            first.saturating_add(run.latency)
        } else {
            first
        };
        let begin = first.max(input);
        let end = last.saturating_add(run.latency).min(block_end);
        if end <= begin {
            return None;
        }
        let heard_until = run.goes_on_until.map_or(last, |until| {
            sample_at_or_after(until.ticks(), self.sample_rate)
        });
        Some(ClipWindow {
            offset: usize::try_from(begin - input).ok()?,
            count: usize::try_from(end - begin).ok()?,
            content: usize::try_from((heard_until.min(end) - begin).max(0)).ok()?,
        })
    }

    /// Runs a clip's chain over `count` samples starting at `input`, resetting it unless it
    /// continues from where it stopped.
    fn apply_clip_chain(
        &mut self,
        (bus, position): (usize, usize),
        input: i64,
        transport: TransportState,
        count: usize,
        context: &SampleContext<'_>,
    ) {
        let ctx = self.ctx(input, transport);
        let (layout, sample_rate, max_block) = (self.layout, self.sample_rate, self.max_block);
        let Some(clip_chain) = self.nodes[bus].clips[position].chain.as_mut() else {
            return;
        };
        if clip_chain.chain.is_none() {
            self.live_chains.push((bus, position));
        }
        let effects = &clip_chain.effects;
        let (chain, control) = clip_chain
            .chain
            .get_or_insert_with(|| clip_processors(effects, layout, sample_rate, max_block));
        clip_chain.ran_in = self.blocks_mixed;
        if clip_chain.next_input != Some(input) {
            chain.reset();
        }
        clip_chain.next_input = Some(input + i64::try_from(count).unwrap_or(0));
        let controls = control.fill(input, count, sample_rate, context);
        chain.process_in_place_controlled(
            &ctx,
            &controls,
            &mut self.clip_a,
            &mut self.clip_b,
            count,
        );
        #[cfg(test)]
        self.note_held();
    }

    /// Records the clip effects built now in [`Self::most_held`].
    #[cfg(test)]
    fn note_held(&mut self) {
        let held = self
            .live_chains
            .iter()
            .filter_map(|&(bus, position)| self.nodes[bus].clips[position].chain.as_ref())
            .filter(|clip| clip.chain.is_some())
            .fold((0, 0), |(effects, delay), clip| {
                (
                    effects + clip.effects.len(),
                    delay
                        + clip
                            .effects
                            .iter()
                            .map(AudioEffect::delay_ticks)
                            .sum::<u64>(),
                )
            });
        self.most_held = (self.most_held.0.max(held.0), self.most_held.1.max(held.1));
    }

    /// Applies gain, fades, and panning, then sums into the bus. Constant gain and pan with no
    /// fade in the window are evaluated once; otherwise they follow [`fill_envelope`].
    #[allow(clippy::too_many_arguments)]
    fn mix_clip_into_bus(
        &mut self,
        clip: &ActiveAudioClip,
        bus_index: usize,
        start_sample: i64,
        offset: usize,
        count: usize,
        frames: usize,
        context: &SampleContext<'_>,
    ) {
        let channels = self.layout.channels();
        let sample_rate = self.sample_rate;
        let bus = &mut self.nodes[bus_index];
        let first = start_sample + i64::try_from(offset).unwrap_or(0);
        bus.make_live(channels, frames);
        let gain = constant_value(&clip.audio.gain).map(|gain| gain.clamp(0.0, MAX_GAIN));
        let weights =
            constant_value(&clip.audio.pan).map(|pan| pan_gains(pan.clamp(-1.0, 1.0), channels));
        if let (Some(gain), Some(weights), false) =
            (gain, weights, fades_reach(clip, first, count, sample_rate))
        {
            for (channel, weight) in weights.iter().enumerate().take(channels) {
                let input = &self.clip_a[channel][..count];
                let output = &mut bus.output[channel][offset..offset + count];
                for (output, sample) in output.iter_mut().zip(input) {
                    *output += sample * gain * weight;
                }
            }
            return;
        }
        let audio = clip.audio;
        fill_envelope(
            &mut self.envelope[..],
            first,
            count,
            sample_rate,
            |ticks| {
                earliest(
                    earliest(
                        next_knot(&audio.gain, ticks, context),
                        next_knot(&audio.pan, ticks, context),
                    ),
                    next_fade_edge(clip, ticks),
                )
            },
            |time| {
                let gain = sample_scalar(&audio.gain, time, context).clamp(0.0, MAX_GAIN)
                    * fade_gain(clip, time);
                let [left, right] = pan_gains(sample_scalar(&audio.pan, time, context), channels);
                [gain, left, right]
            },
        );
        let [gains, left, right, _] = &self.envelope;
        for (channel, weights) in [left, right].into_iter().enumerate().take(channels) {
            let input = &self.clip_a[channel][..count];
            let output = &mut bus.output[channel][offset..offset + count];
            for (((output, sample), gain), weight) in
                output.iter_mut().zip(input).zip(gains).zip(weights)
            {
                *output += sample * gain * weight;
            }
        }
    }

    fn mix_tracks_and_buses(
        &mut self,
        start: i64,
        transport: TransportState,
        frames: usize,
        stages: Stages,
        context: &SampleContext<'_>,
    ) {
        for position in 0..self.nodes_sources_first.len() {
            let node = self.nodes_sources_first[position];
            if node >= self.track_count {
                self.sum_into_bus(node, start, frames, stages, context);
            }
            self.run_chain(node, start, transport, frames, stages, context);
            if self.nodes[node].feeds_taps() {
                self.feed_delayed_taps(node, start, frames, stages, context);
            }
        }
    }

    fn run_chain(
        &mut self,
        index: usize,
        start: i64,
        transport: TransportState,
        frames: usize,
        stages: Stages,
        context: &SampleContext<'_>,
    ) {
        let channels = self.layout.channels();
        let sample_rate = self.sample_rate;
        let bus = &mut self.nodes[index];
        if !bus.processed || !stages.run(bus.chain_lead) || bus.chain.passes_through() {
            return;
        }
        let input = start + bus.ahead_of_output + bus.latency;
        let ctx = &ProcessCtx {
            position: MediaTime::from_ticks(ticks_at(input, sample_rate)),
            sample_position: input,
            sample_rate,
            transport,
        };
        bus.make_live(channels, frames);
        for channel in 0..channels {
            self.bus_in[channel][..frames].copy_from_slice(&bus.output[channel][..frames]);
        }
        if bus.keys.is_empty() {
            let controls = bus.control.fill(input, frames, sample_rate, context);
            let block = (&self.bus_in, &mut bus.output, frames);
            process_block(&mut bus.chain, ctx, channels, &[], &controls, block);
            return;
        }
        let mut chain = std::mem::replace(&mut bus.chain, ProcessorChain::new(self.layout));
        let mut control = std::mem::replace(&mut bus.control, ChainControl::none());
        let mut output = std::mem::take(&mut bus.output);
        let keys = edge::key_planes(&self.nodes[index].keys, &self.nodes, frames);
        let controls = control.fill(input, frames, sample_rate, context);
        let block = (&self.bus_in, &mut output, frames);
        process_block(&mut chain, ctx, channels, &keys, &controls, block);
        let bus = &mut self.nodes[index];
        bus.chain = chain;
        bus.control = control;
        bus.output = output;
    }

    fn sum_into_bus(
        &mut self,
        index: usize,
        start: i64,
        frames: usize,
        stages: Stages,
        context: &SampleContext<'_>,
    ) {
        let channels = self.layout.channels();
        let bus = &self.nodes[index];
        if !bus.processed
            || !stages.run(bus.chain_lead)
            || !bus
                .inputs
                .iter()
                .any(|&input| edge::carries(input, &self.nodes))
        {
            return;
        }
        self.nodes[index].make_live(channels, frames);
        let mut sum = std::mem::take(&mut self.nodes[index].output);
        edge::add_inputs(
            &self.nodes[index].inputs,
            &self.edges,
            &self.nodes,
            &mut sum,
            &mut BlockRun {
                start,
                frames,
                channels,
                sample_rate: self.sample_rate,
                envelope: &mut self.envelope,
                context,
            },
        );
        self.nodes[index].output = sum;
    }

    fn feed_delayed_taps(
        &mut self,
        index: usize,
        start: i64,
        frames: usize,
        stages: Stages,
        context: &SampleContext<'_>,
    ) {
        let node = &mut self.nodes[index];
        if !node.processed || !stages.run(node.chain_lead) {
            return;
        }
        edge::feed_delayed_taps(
            node,
            &mut BlockRun {
                start,
                frames,
                channels: self.layout.channels(),
                sample_rate: self.sample_rate,
                envelope: &mut self.envelope,
                context,
            },
            stages,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_master(
        &mut self,
        start_sample: i64,
        master_input: i64,
        transport: TransportState,
        frames: usize,
        stages: Stages,
        complete: bool,
        context: &SampleContext<'_>,
    ) {
        let channels = self.layout.channels();
        let input_ctx = self.ctx(master_input, transport);
        let ctx = &self.ctx(start_sample, transport);
        let keys = edge::key_planes(&self.master_keys, &self.nodes, frames);
        let controls = self
            .master_control
            .fill(master_input, frames, self.sample_rate, context);
        let block = (&self.mix, &mut self.output, frames);
        process_block(
            &mut self.master_chain,
            &input_ctx,
            channels,
            &keys,
            &controls,
            block,
        );
        if let Some(gain) = constant_value(&self.master.gain) {
            let gain = gain.clamp(0.0, MAX_GAIN);
            for channel in 0..channels {
                for sample in &mut self.output[channel][..frames] {
                    *sample *= gain;
                }
            }
        } else {
            let gain = &self.master.gain;
            fill_envelope(
                &mut self.envelope[..],
                start_sample,
                frames,
                self.sample_rate,
                |ticks| next_knot(gain, ticks, context),
                |time| [sample_scalar(gain, time, context).clamp(0.0, MAX_GAIN)],
            );
            for channel in 0..channels {
                let envelope = &self.envelope[0][..frames];
                for (sample, gain) in self.output[channel][..frames].iter_mut().zip(envelope) {
                    *sample *= gain;
                }
            }
        }
        if self.normalization_gain.to_bits() != 1.0_f32.to_bits() {
            for channel in 0..channels {
                for sample in &mut self.output[channel][..frames] {
                    *sample *= self.normalization_gain;
                }
            }
        }
        // Meter only complete requested blocks, never replayed history or blocks missing a source.
        let measured = stages.target.is_none() && complete;
        if measured && let Some(meter) = self.meter.as_mut() {
            let planes = [&self.output[0][..frames], &self.output[1][..frames]];
            // The meter was made for this layout, so the block always fits.
            let _ = meter.push(&planes[..channels]);
        }
        if let Some(limiter) = self
            .limiter
            .as_mut()
            .filter(|_| stages.run(self.limiter_lead))
        {
            for channel in 0..channels {
                self.mix[channel][..frames].copy_from_slice(&self.output[channel][..frames]);
            }
            match channels {
                1 => limiter.process(
                    ctx,
                    &[&self.mix[0][..frames]],
                    &mut [&mut self.output[0][..frames]],
                ),
                2 => {
                    let (left, right) = self.output.split_at_mut(1);
                    limiter.process(
                        ctx,
                        &[&self.mix[0][..frames], &self.mix[1][..frames]],
                        &mut [&mut left[0][..frames], &mut right[0][..frames]],
                    );
                }
                _ => {}
            }
        }
        if measured && let Some(meter) = self.output_meter.as_mut() {
            let planes = [&self.output[0][..frames], &self.output[1][..frames]];
            let _ = meter.push(&planes[..channels]);
        }
    }
}
