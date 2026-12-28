#![allow(clippy::needless_range_loop)]

use crate::{
    CONTROL_INTERVAL, ChannelLayout, ControlLane, Controls, ProcessCtx, Processor, SettlingHorizon,
    StateBlob, StateError,
};

/// Why a [`ProcessorChain`] refuses a processor.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ChainError {
    /// The processor reads a second bus ([`Processor::inputs_per_output`]), which
    /// [`ProcessorChain::push`] cannot supply.
    MultipleInputs,
    /// The processor does not read exactly one second bus for [`ProcessorChain::push_keyed`] to
    /// supply as its key.
    NotKeyed,
}

impl core::fmt::Display for ChainError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(match self {
            Self::MultipleInputs => {
                "a processor that reads a second input per output is pushed with its key"
            }
            Self::NotKeyed => "a keyed processor reads two inputs per output",
        })
    }
}

impl std::error::Error for ChainError {}

/// Where and why a [`ProcessorChain`] refused a saved state. The chain is unchanged.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct ChainStateError {
    /// The refusing node's index; `None` for the chain's own node count, framing or bypass
    /// record.
    pub node: Option<usize>,
    /// Why.
    pub error: StateError,
}

impl ChainStateError {
    const fn chain(error: StateError) -> Self {
        Self { node: None, error }
    }
}

impl core::fmt::Display for ChainStateError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.node {
            Some(node) => write!(formatter, "node {node}: {}", self.error),
            None => write!(formatter, "the chain: {}", self.error),
        }
    }
}

impl std::error::Error for ChainStateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// How far a chain has been prepared since its processors last changed.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Prepared {
    /// Not prepared since the last push; processing passes input through.
    No,
    /// By [`ProcessorChain::prepare_nodes`]; only [`ProcessorChain::process_in_place`] runs
    /// nodes.
    Nodes,
    /// By [`ProcessorChain::prepare`].
    Full,
}

/// Ordered processor chain with all realtime scratch allocated by `prepare`.
///
/// Until prepared (initially and after each `push`), a chain passes its input through.
///
/// Each node's context is moved back by the latency of the nodes before it, so sample-addressed
/// nodes (fades, automation) after a lookahead act on the audio they receive.
pub struct ProcessorChain {
    processors: Vec<Box<dyn Processor>>,
    key_slots: Vec<Option<usize>>,
    keyed: usize,
    silence: Vec<f32>,
    layout: ChannelLayout,
    scratch_a: [Vec<f32>; 2],
    scratch_b: [Vec<f32>; 2],
    bypass: bool,
    prepared: Prepared,
    max_block: usize,
    /// Whether [`Self::dry`] is kept, which starts with the first [`Self::set_bypass`].
    bypassable: bool,
    /// The last [`Self::latency_samples`] of input, played while bypassed.
    dry: DelayLine,
}

impl ProcessorChain {
    /// Creates an empty chain for a validated layout.
    #[must_use]
    pub fn new(layout: ChannelLayout) -> Self {
        Self {
            processors: Vec::new(),
            key_slots: Vec::new(),
            keyed: 0,
            silence: Vec::new(),
            layout,
            scratch_a: [Vec::new(), Vec::new()],
            scratch_b: [Vec::new(), Vec::new()],
            bypass: false,
            prepared: Prepared::No,
            max_block: 0,
            bypassable: false,
            dry: DelayLine::default(),
        }
    }
    /// Adds a processor outside the realtime path. The chain passes input through until prepared
    /// again.
    ///
    /// # Errors
    /// Returns [`ChainError::MultipleInputs`] for a processor that reads more than one input per
    /// output.
    pub fn push(&mut self, processor: impl Processor + 'static) -> Result<(), ChainError> {
        if processor.inputs_per_output() != 1 {
            return Err(ChainError::MultipleInputs);
        }
        self.processors.push(Box::new(processor));
        self.key_slots.push(None);
        self.prepared = Prepared::No;
        Ok(())
    }
    /// Adds a processor that reads a key as its second bus, outside the realtime path, and
    /// returns its key slot: its position among the chain's keyed processors, which
    /// [`Self::process_keyed`] supplies keys by.
    ///
    /// # Errors
    /// Returns [`ChainError::NotKeyed`] for a processor that does not read two inputs per output.
    pub fn push_keyed(&mut self, processor: impl Processor + 'static) -> Result<usize, ChainError> {
        if processor.inputs_per_output() != 2 {
            return Err(ChainError::NotKeyed);
        }
        self.processors.push(Box::new(processor));
        self.key_slots.push(Some(self.keyed));
        self.keyed += 1;
        self.prepared = Prepared::No;
        Ok(self.keyed - 1)
    }
    /// Sets or clears bypass, outside the realtime path.
    ///
    /// A bypassed chain plays its input delayed by [`Self::latency_samples`] so hosts stay
    /// aligned, and keeps running its nodes so ending the bypass resumes on current audio. The
    /// delayed input record starts with the first call; until it fills, the gap plays silence.
    /// Chains never bypassed keep no record.
    pub fn set_bypass(&mut self, bypass: bool) {
        self.bypass = bypass;
        if !self.bypassable {
            self.bypassable = true;
            if self.prepared != Prepared::No {
                self.dry
                    .resize(self.delay_samples(), self.layout.channels());
            }
        }
        // `process_in_place` needs the chain's own scratch while bypassed.
        if bypass && self.prepared == Prepared::Nodes {
            self.allocate_scratch(false);
        }
    }
    /// Whether [`Self::process`] would only copy input to output (empty or unprepared), so a host
    /// may skip it.
    #[must_use]
    pub fn passes_through(&self) -> bool {
        self.processors.is_empty() || self.prepared == Prepared::No
    }
    /// Whether the chain has been prepared since its processors last changed.
    #[must_use]
    pub fn is_prepared(&self) -> bool {
        self.prepared != Prepared::No
    }
    /// Allocates scratch and prepares every node.
    pub fn prepare(&mut self, sample_rate: u32, max_block: usize) {
        for processor in &mut self.processors {
            processor.prepare(sample_rate, max_block);
        }
        // At least one, so any block length can run in pieces.
        self.max_block = max_block.max(1);
        self.allocate_silence();
        self.prepared = Prepared::Full;
        if self.processors.is_empty() {
            self.scratch_a.iter_mut().for_each(Vec::clear);
            self.scratch_b.iter_mut().for_each(Vec::clear);
            self.dry.resize(0, 0);
            return;
        }
        self.allocate_scratch(true);
        self.dry
            .resize(self.delay_samples(), self.layout.channels());
    }
    /// Prepares the nodes without allocating chain scratch, for chains run only through
    /// [`Self::process_in_place`]. [`Self::process`] passes input through until [`Self::prepare`].
    pub fn prepare_nodes(&mut self, sample_rate: u32, max_block: usize) {
        for processor in &mut self.processors {
            processor.prepare(sample_rate, max_block);
        }
        self.max_block = max_block.max(1);
        self.allocate_silence();
        for channel in self.scratch_a.iter_mut().chain(&mut self.scratch_b) {
            *channel = Vec::new();
        }
        self.prepared = Prepared::Nodes;
        if self.bypass {
            self.allocate_scratch(false);
        }
        self.dry
            .resize(self.delay_samples(), self.layout.channels());
    }
    fn allocate_silence(&mut self) {
        self.silence.clear();
        if self.keyed > 0 {
            self.silence.resize(self.max_block, 0.0);
        }
    }
    fn allocate_scratch(&mut self, both: bool) {
        for channel in 0..self.layout.channels() {
            self.scratch_a[channel].resize(self.max_block, 0.0);
            if both {
                self.scratch_b[channel].resize(self.max_block, 0.0);
            }
        }
    }
    fn delay_samples(&self) -> usize {
        if self.bypassable {
            usize::try_from(self.latency_samples()).unwrap_or(usize::MAX)
        } else {
            0
        }
    }
    /// Processes the first `frames` samples of each `buffer` channel in place without
    /// allocating. `spare` holds intermediate node output and may swap allocations with `buffer`;
    /// both need `frames` samples per layout channel.
    pub fn process_in_place(
        &mut self,
        ctx: &ProcessCtx,
        buffer: &mut [Vec<f32>; 2],
        spare: &mut [Vec<f32>; 2],
        frames: usize,
    ) {
        self.process_in_place_controlled(ctx, &Controls::default(), buffer, spare, frames);
    }
    /// As [`Self::process_in_place`], retuning the nodes `controls` holds a lane for.
    pub fn process_in_place_controlled(
        &mut self,
        ctx: &ProcessCtx,
        controls: &Controls<'_>,
        buffer: &mut [Vec<f32>; 2],
        spare: &mut [Vec<f32>; 2],
        frames: usize,
    ) {
        let channels = self.layout.channels();
        if self.processors.is_empty() || self.prepared == Prepared::No {
            return;
        }
        let frames = buffer
            .iter()
            .take(channels)
            .chain(spare.iter().take(channels))
            .map(Vec::len)
            .fold(frames, usize::min);
        if !self.bypass {
            for channel in 0..channels {
                self.dry.remember(channel, &buffer[channel][..frames]);
            }
            self.dry.advance(frames);
            let mut upstream = 0_u32;
            let mut lanes = Lanes::of(controls);
            for (index, processor) in self.processors.iter_mut().enumerate() {
                let node_ctx = ctx.offset_by(-i64::from(upstream));
                let retune = lanes.take(index);
                if self.key_slots[index].is_some() {
                    process_keyed_by_silence(
                        processor.as_mut(),
                        &node_ctx,
                        channels,
                        &self.silence,
                        retune,
                        (buffer, 0..frames),
                        (spare, 0..frames),
                    );
                } else {
                    process_node(
                        processor.as_mut(),
                        &node_ctx,
                        channels,
                        None,
                        retune,
                        (buffer, 0..frames),
                        (spare, 0..frames),
                    );
                }
                core::mem::swap(buffer, spare);
                upstream = upstream.saturating_add(processor.latency_samples());
            }
            return;
        }
        // Bypassed: nodes alternate between `spare` and the chain scratch, in scratch-sized
        // pieces, and the buffer becomes the delayed input.
        let piece = self.scratch_a[0].len().max(1);
        let mut start = 0;
        while start < frames {
            let end = (start + piece).min(frames);
            let count = end - start;
            let piece_ctx = ctx.offset_by(i64::try_from(start).unwrap_or(i64::MAX));
            let mut upstream = 0_u32;
            let mut lanes = Lanes::of(controls);
            for (index, processor) in self.processors.iter_mut().enumerate() {
                let node_ctx = piece_ctx.offset_by(-i64::from(upstream));
                let key = self.key_slots[index].map(|_| silent_key(&self.silence, count));
                let retune = lanes.take(index);
                if index == 0 {
                    process_node(
                        processor.as_mut(),
                        &node_ctx,
                        channels,
                        key,
                        retune,
                        (buffer, start..end),
                        (spare, start..end),
                    );
                } else if index % 2 == 1 {
                    process_node(
                        processor.as_mut(),
                        &node_ctx,
                        channels,
                        key,
                        retune,
                        (spare, start..end),
                        (&mut self.scratch_a, 0..count),
                    );
                } else {
                    process_node(
                        processor.as_mut(),
                        &node_ctx,
                        channels,
                        key,
                        retune,
                        (&self.scratch_a, 0..count),
                        (spare, start..end),
                    );
                }
                upstream = upstream.saturating_add(processor.latency_samples());
            }
            for channel in 0..channels {
                self.dry
                    .process_in_place(channel, &mut buffer[channel][start..end]);
            }
            self.dry.advance(count);
            start = end;
        }
    }
    /// Sum of serial node latencies; zero while unprepared.
    #[must_use]
    pub fn latency_samples(&self) -> u32 {
        if self.prepared == Prepared::No {
            return 0;
        }
        self.processors.iter().fold(0_u32, |total, processor| {
            total.saturating_add(processor.latency_samples())
        })
    }
    /// Sum of the latencies of the nodes from `index` to the end; zero while unprepared.
    #[must_use]
    pub fn latency_from(&self, index: usize) -> u32 {
        if self.prepared == Prepared::No {
            return 0;
        }
        self.processors
            .iter()
            .skip(index)
            .fold(0_u32, |total, processor| {
                total.saturating_add(processor.latency_samples())
            })
    }
    /// How many nodes were added with [`Self::push_keyed`].
    #[must_use]
    pub const fn key_slots(&self) -> usize {
        self.keyed
    }
    /// Sum of the serial processors' histories ([`Processor::history_samples`]).
    #[must_use]
    pub fn history_samples(&self, horizon: SettlingHorizon) -> u32 {
        self.processors.iter().fold(0_u32, |total, processor| {
            total.saturating_add(processor.history_samples(horizon))
        })
    }
    /// Clears all histories.
    pub fn reset(&mut self) {
        for processor in &mut self.processors {
            processor.reset();
        }
        for channel in &mut self.scratch_a {
            channel.fill(0.0);
        }
        for channel in &mut self.scratch_b {
            channel.fill(0.0);
        }
        self.dry.reset();
    }
    /// Processes one block without allocating, covering the shortest input or output channel.
    /// Blocks longer than `max_block` run in pieces. With missing layout channels the outputs are
    /// silenced. Keyed nodes read silence as their key.
    pub fn process(&mut self, ctx: &ProcessCtx, inputs: &[&[f32]], outputs: &mut [&mut [f32]]) {
        self.process_keyed(ctx, inputs, &[], outputs);
    }
    /// As [`Self::process`], with the key of each keyed node by its key slot, one plane per
    /// layout channel. A key that is missing or shorter than the block is silence.
    pub fn process_keyed(
        &mut self,
        ctx: &ProcessCtx,
        inputs: &[&[f32]],
        keys: &[[&[f32]; 2]],
        outputs: &mut [&mut [f32]],
    ) {
        self.process_controlled(ctx, inputs, keys, &Controls::default(), outputs);
    }
    /// As [`Self::process_keyed`], retuning the nodes `controls` holds a lane for. A retuned
    /// node's key is cut at the same samples as its program.
    pub fn process_controlled(
        &mut self,
        ctx: &ProcessCtx,
        inputs: &[&[f32]],
        keys: &[[&[f32]; 2]],
        controls: &Controls<'_>,
        outputs: &mut [&mut [f32]],
    ) {
        let channels = self.layout.channels();
        if inputs.len() < channels || outputs.len() < channels {
            for output in outputs.iter_mut() {
                output.fill(0.0);
            }
            return;
        }
        let frames = inputs
            .iter()
            .take(channels)
            .map(|v| v.len())
            .chain(outputs.iter().take(channels).map(|v| v.len()))
            .min()
            .unwrap_or(0);
        if self.processors.is_empty() || self.prepared != Prepared::Full {
            for channel in 0..channels {
                outputs[channel][..frames].copy_from_slice(&inputs[channel][..frames]);
            }
            return;
        }
        let piece = self.scratch_a[0].len();
        let mut start = 0;
        while start < frames {
            let end = (start + piece).min(frames);
            let count = end - start;
            for channel in 0..channels {
                self.scratch_a[channel][..count].copy_from_slice(&inputs[channel][start..end]);
            }
            let piece_ctx = ctx.offset_by(i64::try_from(start).unwrap_or(i64::MAX));
            let mut upstream = 0_u32;
            let mut lanes = Lanes::of(controls);
            for (index, processor) in self.processors.iter_mut().enumerate() {
                let node_ctx = piece_ctx.offset_by(-i64::from(upstream));
                let key = self.key_slots[index].map(|slot| {
                    let silent = silent_key(&self.silence, count);
                    keys.get(slot).map_or(silent, |planes| {
                        let piece_of = |plane: usize| {
                            planes[plane.min(channels - 1)]
                                .get(start..end)
                                .unwrap_or(silent[0])
                        };
                        [piece_of(0), piece_of(1)]
                    })
                });
                process_node(
                    processor.as_mut(),
                    &node_ctx,
                    channels,
                    key,
                    lanes.take(index),
                    (&self.scratch_a, 0..count),
                    (&mut self.scratch_b, 0..count),
                );
                core::mem::swap(&mut self.scratch_a, &mut self.scratch_b);
                upstream = upstream.saturating_add(processor.latency_samples());
            }
            for channel in 0..channels {
                if self.bypass {
                    self.dry.process(
                        channel,
                        &inputs[channel][start..end],
                        &mut outputs[channel][start..end],
                    );
                } else {
                    self.dry.remember(channel, &inputs[channel][start..end]);
                    outputs[channel][start..end].copy_from_slice(&self.scratch_a[channel][..count]);
                }
            }
            self.dry.advance(count);
            start = end;
        }
    }
    /// Serializes each processor state with length framing, then the bypass record.
    #[must_use]
    pub fn save_state(&self) -> StateBlob {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(
            &(u32::try_from(self.processors.len()).unwrap_or(u32::MAX)).to_le_bytes(),
        );
        for state in self
            .processors
            .iter()
            .map(|processor| processor.save_state())
            .chain(core::iter::once(self.dry.save_state()))
        {
            bytes.extend_from_slice(
                &(u64::try_from(state.as_bytes().len()).unwrap_or(u64::MAX)).to_le_bytes(),
            );
            bytes.extend_from_slice(state.as_bytes());
        }
        StateBlob::new(bytes)
    }
    /// Restores a state saved by a chain of the same nodes and preparation, atomically: if a node
    /// refuses, earlier nodes are rolled back.
    ///
    /// A missing bypass record leaves this chain's empty; a record this chain does not keep is
    /// dropped.
    ///
    /// # Errors
    /// Returns where and why the state was refused.
    pub fn load_state(&mut self, state: &StateBlob) -> Result<(), ChainStateError> {
        let (nodes, record) = Self::split_state(state.as_bytes(), self.processors.len())
            .ok_or(ChainStateError::chain(StateError::Mismatch))?;
        let record = self
            .dry
            .check_record(&record)
            .map_err(ChainStateError::chain)?;
        let snapshot = self
            .processors
            .iter()
            .map(|processor| processor.save_state())
            .collect::<Vec<_>>();
        for (index, part) in nodes.iter().enumerate() {
            if let Err(error) = self.processors[index].load_state(part) {
                undo(&mut self.processors[..index], &snapshot);
                return Err(ChainStateError {
                    node: Some(index),
                    error,
                });
            }
        }
        self.dry.load_record(record);
        Ok(())
    }
    /// The [`Processor::save_state`] of the node at `index`, for carrying history across a chain
    /// rebuild with [`Self::load_node_state`].
    #[must_use]
    pub fn node_state(&self, index: usize) -> Option<StateBlob> {
        self.processors
            .get(index)
            .map(|processor| processor.save_state())
    }
    /// Restores the node at `index` from [`Self::node_state`], atomically.
    ///
    /// # Errors
    /// Returns [`StateError::Mismatch`] past the last node, or the node's own refusal.
    pub fn load_node_state(&mut self, index: usize, state: &StateBlob) -> Result<(), StateError> {
        self.processors
            .get_mut(index)
            .ok_or(StateError::Mismatch)?
            .load_state(state)
    }
    /// Splits a chain state into `count` node states and the bypass record.
    fn split_state(bytes: &[u8], count: usize) -> Option<(Vec<StateBlob>, StateBlob)> {
        let saved = u32::from_le_bytes(bytes.get(0..4)?.try_into().ok()?);
        if usize::try_from(saved).ok()? != count {
            return None;
        }
        let mut offset = 4;
        let mut parts = Vec::with_capacity(count + 1);
        for _ in 0..=count {
            let length = usize::try_from(u64::from_le_bytes(
                bytes.get(offset..offset + 8)?.try_into().ok()?,
            ))
            .ok()?;
            let end = (offset + 8).checked_add(length)?;
            parts.push(StateBlob::new(bytes.get(offset + 8..end)?.to_vec()));
            offset = end;
        }
        let record = parts.pop()?;
        (offset == bytes.len()).then_some((parts, record))
    }
}

/// Rolls `processors` back to their own `snapshot`; a processor that refuses its own state is
/// reset.
fn undo(processors: &mut [Box<dyn Processor>], snapshot: &[StateBlob]) {
    for (processor, state) in processors.iter_mut().zip(snapshot) {
        if processor.load_state(state).is_err() {
            processor.reset();
        }
    }
}

/// Runs `processor` over `range` of `input` into `output` on the first `channels`.
fn process_processor(
    processor: &mut dyn Processor,
    ctx: &ProcessCtx,
    channels: usize,
    (input, from): (&[Vec<f32>; 2], core::ops::Range<usize>),
    (output, to): (&mut [Vec<f32>; 2], core::ops::Range<usize>),
) {
    match channels {
        1 => processor.process(ctx, &[&input[0][from]], &mut [&mut output[0][to]]),
        2 => {
            let (left, right) = output.split_at_mut(1);
            processor.process(
                ctx,
                &[&input[0][from.clone()], &input[1][from]],
                &mut [&mut left[0][to.clone()], &mut right[0][to]],
            );
        }
        _ => {}
    }
}

fn silent_key(silence: &[f32], count: usize) -> [&[f32]; 2] {
    let plane = &silence[..count.min(silence.len())];
    [plane, plane]
}

fn process_processor_with_key(
    processor: &mut dyn Processor,
    ctx: &ProcessCtx,
    channels: usize,
    key: Option<[&[f32]; 2]>,
    (input, from): (&[Vec<f32>; 2], core::ops::Range<usize>),
    (output, to): (&mut [Vec<f32>; 2], core::ops::Range<usize>),
) {
    let Some(key) = key else {
        process_processor(processor, ctx, channels, (input, from), (output, to));
        return;
    };
    match channels {
        1 => processor.process(ctx, &[&input[0][from], key[0]], &mut [&mut output[0][to]]),
        2 => {
            let (left, right) = output.split_at_mut(1);
            processor.process(
                ctx,
                &[&input[0][from.clone()], &input[1][from], key[0], key[1]],
                &mut [&mut left[0][to.clone()], &mut right[0][to]],
            );
        }
        _ => {}
    }
}

fn process_keyed_by_silence(
    processor: &mut dyn Processor,
    ctx: &ProcessCtx,
    channels: usize,
    silence: &[f32],
    retune: Option<Retune<'_>>,
    (input, from): (&[Vec<f32>; 2], core::ops::Range<usize>),
    (output, to): (&mut [Vec<f32>; 2], core::ops::Range<usize>),
) {
    let piece = silence.len().max(1);
    let mut done = 0;
    while done < from.len() {
        let count = piece.min(from.len() - done);
        process_node(
            processor,
            &ctx.offset_by(i64::try_from(done).unwrap_or(i64::MAX)),
            channels,
            Some(silent_key(silence, count)),
            retune,
            (input, from.start + done..from.start + done + count),
            (output, to.start + done..to.start + done + count),
        );
        done += count;
    }
}

#[derive(Clone, Copy)]
struct Retune<'a> {
    lane: &'a ControlLane,
    controls: &'a Controls<'a>,
}

struct Lanes<'a> {
    controls: &'a Controls<'a>,
    next: usize,
}

impl<'a> Lanes<'a> {
    const fn of(controls: &'a Controls<'a>) -> Self {
        Self { controls, next: 0 }
    }

    fn take(&mut self, node: usize) -> Option<Retune<'a>> {
        let lane = self
            .controls
            .lanes
            .get(self.next)
            .filter(|lane| lane.node == node)?;
        self.next += 1;
        Some(Retune {
            lane,
            controls: self.controls,
        })
    }
}

fn process_node(
    processor: &mut dyn Processor,
    ctx: &ProcessCtx,
    channels: usize,
    key: Option<[&[f32]; 2]>,
    retune: Option<Retune<'_>>,
    (input, from): (&[Vec<f32>; 2], core::ops::Range<usize>),
    (output, to): (&mut [Vec<f32>; 2], core::ops::Range<usize>),
) {
    let Some(Retune { lane, controls }) = retune else {
        process_processor_with_key(processor, ctx, channels, key, (input, from), (output, to));
        return;
    };
    let params = processor.control_params();
    let count = from.len();
    let mut done = 0;
    while done < count {
        let offset = i64::try_from(done).unwrap_or(i64::MAX);
        let sample = ctx.sample_position.saturating_add(offset);
        let next_point = (sample.div_euclid(CONTROL_INTERVAL) + 1).saturating_mul(CONTROL_INTERVAL);
        let run = usize::try_from(next_point - sample)
            .unwrap_or(count)
            .clamp(1, count - done);
        processor.control(&controls.span_at(lane, sample, params));
        process_processor_with_key(
            processor,
            &ctx.offset_by(offset),
            channels,
            key.map(|key| key.map(|plane| plane.get(done..done + run).unwrap_or(&[]))),
            (input, from.start + done..from.start + done + run),
            (output, to.start + done..to.start + done + run),
        );
        done += run;
    }
}

/// A fixed delay of whole samples on up to two channels that share one cursor: process each
/// channel of a block, then call [`Self::advance`] once.
#[derive(Clone, Debug, Default)]
pub struct DelayLine {
    lines: [Vec<f32>; 2],
    cursor: usize,
}

impl DelayLine {
    /// A silent delay of `samples` on `channels` channels. A delay of zero passes through.
    #[must_use]
    pub fn new(samples: usize, channels: usize) -> Self {
        let mut delay = Self::default();
        delay.resize(samples, channels);
        delay
    }
    /// The delay in samples.
    #[must_use]
    pub fn samples(&self) -> usize {
        self.lines[0].len()
    }
    /// Empties the delay and makes it `samples` long on `channels` channels.
    fn resize(&mut self, samples: usize, channels: usize) {
        for (channel, line) in self.lines.iter_mut().enumerate() {
            line.clear();
            if channel < channels {
                line.resize(samples, 0.0);
            } else {
                line.shrink_to_fit();
            }
        }
        self.cursor = 0;
    }
    /// Clears the held samples.
    pub fn reset(&mut self) {
        for line in &mut self.lines {
            line.fill(0.0);
        }
        self.cursor = 0;
    }
    /// Writes `input` delayed into `output` for one channel, covering the shorter of the two.
    pub fn process(&mut self, channel: usize, input: &[f32], output: &mut [f32]) {
        let line = &mut self.lines[channel];
        let frames = input.len().min(output.len());
        if line.is_empty() {
            output[..frames].copy_from_slice(&input[..frames]);
            return;
        }
        let mut cursor = self.cursor;
        let mut done = 0;
        while done < frames {
            let run = (frames - done).min(line.len() - cursor);
            output[done..done + run].copy_from_slice(&line[cursor..cursor + run]);
            line[cursor..cursor + run].copy_from_slice(&input[done..done + run]);
            done += run;
            cursor = (cursor + run) % line.len();
        }
    }
    /// Replaces one channel's `samples` with themselves delayed.
    pub fn process_in_place(&mut self, channel: usize, samples: &mut [f32]) {
        let line = &mut self.lines[channel];
        if line.is_empty() {
            return;
        }
        let mut cursor = self.cursor;
        let mut done = 0;
        while done < samples.len() {
            let run = (samples.len() - done).min(line.len() - cursor);
            line[cursor..cursor + run].swap_with_slice(&mut samples[done..done + run]);
            done += run;
            cursor = (cursor + run) % line.len();
        }
    }
    /// Records `input` as [`Self::delay`] would, without writing it out.
    fn remember(&mut self, channel: usize, input: &[f32]) {
        let line = &mut self.lines[channel];
        let length = line.len();
        if length == 0 {
            return;
        }
        let skip = input.len().saturating_sub(length);
        let mut cursor = (self.cursor + skip % length) % length;
        for &sample in &input[skip..] {
            line[cursor] = sample;
            cursor += 1;
            if cursor == length {
                cursor = 0;
            }
        }
    }
    /// Moves every channel on by `frames` samples, after each was processed over them.
    pub fn advance(&mut self, frames: usize) {
        let length = self.lines[0].len();
        if length != 0 {
            self.cursor = (self.cursor + frames % length) % length;
        }
    }
    /// The held samples and the cursor.
    #[must_use]
    pub fn save_state(&self) -> StateBlob {
        let mut bytes = Vec::with_capacity(8 + self.lines.iter().map(Vec::len).sum::<usize>() * 4);
        bytes.extend_from_slice(&(u64::try_from(self.cursor).unwrap_or(0)).to_le_bytes());
        for value in self.lines.iter().flatten() {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        StateBlob::new(bytes)
    }
    /// The cursor of a state saved by a delay of the same length and channels. Any sample values
    /// are accepted.
    fn check(&self, state: &StateBlob) -> Result<usize, StateError> {
        let bytes = state.as_bytes();
        let samples = self.lines.iter().map(Vec::len).sum::<usize>();
        if bytes.len() != 8 + samples * 4 {
            return Err(StateError::Mismatch);
        }
        let cursor = usize::try_from(u64::from_le_bytes(
            bytes[..8].try_into().expect("fixed range"),
        ))
        .map_err(|_| StateError::Invalid)?;
        if cursor >= self.lines[0].len().max(1) {
            return Err(StateError::Invalid);
        }
        Ok(cursor)
    }
    /// Restores a state saved by a delay of the same length and channels.
    ///
    /// # Errors
    /// Returns [`StateError::Mismatch`] for another length or channel count and
    /// [`StateError::Invalid`] for a cursor past the end; the delay is unchanged.
    pub fn load_state(&mut self, state: &StateBlob) -> Result<(), StateError> {
        let cursor = self.check(state)?;
        self.load(state, cursor);
        Ok(())
    }
    /// Restores a state [`Self::check`] took, at the cursor it returned.
    fn load(&mut self, state: &StateBlob, cursor: usize) {
        let values = state.as_bytes()[8..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| f32::from_le_bytes(*word));
        for (target, value) in self.lines.iter_mut().flatten().zip(values) {
            *target = value;
        }
        self.cursor = cursor;
    }
    /// How a saved bypass record loads ([`Self::load_record`]): whole when both keep one, emptied
    /// when only this chain does, skipped when this chain keeps none.
    fn check_record<'a>(&self, state: &'a StateBlob) -> Result<Record<'a>, StateError> {
        if self.lines[0].is_empty() {
            Ok(Record::Ignore)
        } else if state.as_bytes().len() == 8 {
            Ok(Record::Empty)
        } else {
            Ok(Record::Load(state, self.check(state)?))
        }
    }
    fn load_record(&mut self, record: Record<'_>) {
        match record {
            Record::Ignore => {}
            Record::Empty => self.reset(),
            Record::Load(state, cursor) => self.load(state, cursor),
        }
    }
}

/// What a chain's bypass record does with a saved one.
#[derive(Copy, Clone)]
enum Record<'a> {
    Ignore,
    Empty,
    Load(&'a StateBlob, usize),
}
