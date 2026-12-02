//! The edges of the routing graph: what a sum reads from a track or bus, delayed where needed.

use alpha2_audio::DelayLine;
use alpha2_eval::{SampleContext, sample_scalar};
use alpha2_model::{Animated, MAX_CHAIN_EFFECTS, MAX_GAIN, SendTap};

use super::{MixNode, Stages, constant_value, earliest, fill_envelope, next_keyframe, pan_gains};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sink {
    Master,
    Node(usize),
}

pub(super) enum EdgeSignal {
    Output,
    Send { gain: Animated<f32>, tap: SendTap },
    Key,
}

impl EdgeSignal {
    pub(super) const fn reads_after_fader(&self) -> bool {
        matches!(
            self,
            Self::Output
                | Self::Send {
                    tap: SendTap::PostFader,
                    ..
                }
        )
    }

    const fn send_gain(&self) -> Option<&Animated<f32>> {
        match self {
            Self::Output | Self::Key => None,
            Self::Send { gain, .. } => Some(gain),
        }
    }
}

pub(super) struct Edge {
    pub(super) to: Sink,
    pub(super) signal: EdgeSignal,
    pub(super) live: bool,
    pub(super) waits: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Input {
    pub(super) edge: usize,
    pub(super) from: usize,
    pub(super) delayed_tap: Option<usize>,
}

pub(super) struct KeyInput {
    pub(super) input: Input,
    pub(super) slot: usize,
}

pub(super) struct DelayedTap {
    pub(super) after_fader: bool,
    line: DelayLine,
    delayed: [Vec<f32>; 2],
    pub(super) delayed_this_block: bool,
    pub(super) settling_lead: i64,
}

impl DelayedTap {
    pub(super) fn new(
        after_fader: bool,
        samples: usize,
        channels: usize,
        max_block: usize,
    ) -> Self {
        Self {
            after_fader,
            line: DelayLine::new(samples, channels),
            delayed: super::buffers(max_block),
            delayed_this_block: false,
            settling_lead: 0,
        }
    }

    pub(super) fn samples(&self) -> usize {
        self.line.samples()
    }

    pub(super) fn reads(&self, after_fader: bool, samples: usize) -> bool {
        self.after_fader == after_fader && self.samples() == samples
    }

    pub(super) fn reset(&mut self) {
        self.line.reset();
        self.delayed_this_block = false;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AfterFader {
    AppliedByEachReader,
    Buffered,
}

pub(super) const ENVELOPE_PLANES: usize = 4;
const SEND_PLANE: usize = 3;

pub(super) struct BlockRun<'a, 'c> {
    pub(super) start: i64,
    pub(super) frames: usize,
    pub(super) channels: usize,
    pub(super) sample_rate: u32,
    pub(super) envelope: &'a mut [Vec<f32>; ENVELOPE_PLANES],
    pub(super) context: &'a SampleContext<'c>,
}

fn add(output: &mut f32, value: f32) {
    *output += value;
}

fn set(output: &mut f32, value: f32) {
    *output = value;
}

fn constant_fader(node: &MixNode, channels: usize) -> Option<(f32, [f32; 2])> {
    let gain = constant_value(&node.gain)?.clamp(0.0, MAX_GAIN);
    let pan = constant_value(&node.pan)?.clamp(-1.0, 1.0);
    Some((gain, pan_gains(pan, channels)))
}

fn fill_fader_planes(node: &MixNode, first: i64, run: &mut BlockRun<'_, '_>) {
    let (channels, context) = (run.channels, run.context);
    fill_envelope(
        &mut run.envelope[..SEND_PLANE],
        first,
        run.frames,
        run.sample_rate,
        |ticks| {
            earliest(
                next_keyframe(&node.gain, ticks, context),
                next_keyframe(&node.pan, ticks, context),
            )
        },
        |time| {
            let gain = sample_scalar(&node.gain, time, context).clamp(0.0, MAX_GAIN);
            let [left, right] = pan_gains(sample_scalar(&node.pan, time, context), channels);
            [gain, left, right]
        },
    );
}

fn fill_send_plane(gain: &Animated<f32>, first: i64, run: &mut BlockRun<'_, '_>) {
    let context = run.context;
    fill_envelope(
        &mut run.envelope[SEND_PLANE..],
        first,
        run.frames,
        run.sample_rate,
        |ticks| next_keyframe(gain, ticks, context),
        |time| [sample_scalar(gain, time, context).clamp(0.0, MAX_GAIN)],
    );
}

fn through_fader(
    node: &MixNode,
    target: &mut [Vec<f32>; 2],
    run: &mut BlockRun<'_, '_>,
    combine: impl Fn(&mut f32, f32) + Copy,
) {
    let (channels, frames) = (run.channels, run.frames);
    if let Some((gain, weights)) = constant_fader(node, channels) {
        for (channel, weight) in weights.iter().enumerate().take(channels) {
            let input = &node.output[channel][..frames];
            let output = &mut target[channel][..frames];
            for (output, sample) in output.iter_mut().zip(input) {
                combine(output, sample * gain * weight);
            }
        }
        return;
    }
    fill_fader_planes(node, run.start + node.ahead_of_output, run);
    let [gains, left, right, _] = &*run.envelope;
    for (channel, weights) in [left, right].into_iter().enumerate().take(channels) {
        let input = &node.output[channel][..frames];
        let output = &mut target[channel][..frames];
        for (((output, sample), gain), weight) in
            output.iter_mut().zip(input).zip(gains).zip(weights)
        {
            combine(output, sample * gain * weight);
        }
    }
}

fn through_send(
    gain: &Animated<f32>,
    source: &[Vec<f32>; 2],
    target: &mut [Vec<f32>; 2],
    first: i64,
    run: &mut BlockRun<'_, '_>,
) {
    let (channels, frames) = (run.channels, run.frames);
    if let Some(gain) = constant_value(gain) {
        let gain = gain.clamp(0.0, MAX_GAIN);
        for channel in 0..channels {
            let input = &source[channel][..frames];
            for (output, sample) in target[channel][..frames].iter_mut().zip(input) {
                *output += sample * gain;
            }
        }
        return;
    }
    fill_send_plane(gain, first, run);
    let gains = &run.envelope[SEND_PLANE][..frames];
    for channel in 0..channels {
        let input = &source[channel][..frames];
        for ((output, sample), gain) in target[channel][..frames].iter_mut().zip(input).zip(gains) {
            *output += sample * gain;
        }
    }
}

fn through_fader_and_send(
    node: &MixNode,
    send: &Animated<f32>,
    target: &mut [Vec<f32>; 2],
    run: &mut BlockRun<'_, '_>,
) {
    let (channels, frames) = (run.channels, run.frames);
    let first = run.start + node.ahead_of_output;
    let fader = constant_fader(node, channels);
    let send_gain = constant_value(send).map(|gain| gain.clamp(0.0, MAX_GAIN));
    if let (Some((gain, weights)), Some(send_gain)) = (fader, send_gain) {
        for (channel, weight) in weights.iter().enumerate().take(channels) {
            let input = &node.output[channel][..frames];
            for (output, sample) in target[channel][..frames].iter_mut().zip(input) {
                *output += sample * gain * weight * send_gain;
            }
        }
        return;
    }
    match fader {
        Some((gain, [left, right])) => {
            let [gains, lefts, rights, _] = &mut *run.envelope;
            gains[..frames].fill(gain);
            lefts[..frames].fill(left);
            rights[..frames].fill(right);
        }
        None => fill_fader_planes(node, first, run),
    }
    match send_gain {
        Some(gain) => run.envelope[SEND_PLANE][..frames].fill(gain),
        None => fill_send_plane(send, first, run),
    }
    let [gains, left, right, sends] = &*run.envelope;
    for (channel, weights) in [left, right].into_iter().enumerate().take(channels) {
        let input = &node.output[channel][..frames];
        let output = &mut target[channel][..frames];
        for ((((output, sample), gain), weight), send) in output
            .iter_mut()
            .zip(input)
            .zip(gains)
            .zip(weights)
            .zip(sends)
        {
            *output += sample * gain * weight * send;
        }
    }
}

fn add_planes(source: &[Vec<f32>; 2], target: &mut [Vec<f32>; 2], run: &BlockRun<'_, '_>) {
    for channel in 0..run.channels {
        let input = &source[channel][..run.frames];
        for (output, sample) in target[channel][..run.frames].iter_mut().zip(input) {
            *output += sample;
        }
    }
}

pub(super) fn carries(input: Input, nodes: &[MixNode]) -> bool {
    let node = &nodes[input.from];
    match input.delayed_tap {
        Some(tap) => node.delayed_taps[tap].delayed_this_block,
        None => node.live,
    }
}

pub(super) fn key_planes<'a>(
    keys: &[KeyInput],
    nodes: &'a [MixNode],
    frames: usize,
) -> [[&'a [f32]; 2]; MAX_CHAIN_EFFECTS] {
    let mut planes = [[&[][..]; 2]; MAX_CHAIN_EFFECTS];
    for key in keys {
        if !carries(key.input, nodes) {
            continue;
        }
        let node = &nodes[key.input.from];
        let source = match key.input.delayed_tap {
            Some(tap) => &node.delayed_taps[tap].delayed,
            None => &node.output,
        };
        if let Some(planes) = planes.get_mut(key.slot) {
            *planes = [&source[0][..frames], &source[1][..frames]];
        }
    }
    planes
}

pub(super) fn add_inputs(
    inputs: &[Input],
    edges: &[Edge],
    nodes: &[MixNode],
    target: &mut [Vec<f32>; 2],
    run: &mut BlockRun<'_, '_>,
) {
    for &input in inputs {
        if !carries(input, nodes) {
            continue;
        }
        #[cfg(test)]
        super::BUS_PLANES_SUMMED.set(super::BUS_PLANES_SUMMED.get() + run.channels);
        let edge = &edges[input.edge];
        let node = &nodes[input.from];
        let send = edge.signal.send_gain();
        if let Some(tap) = input.delayed_tap {
            let delayed = &node.delayed_taps[tap].delayed;
            let waits = i64::try_from(edge.waits).unwrap_or(i64::MAX);
            let first = run.start + node.ahead_of_output - waits;
            match send {
                Some(gain) => through_send(gain, delayed, target, first, run),
                None => add_planes(delayed, target, run),
            }
            continue;
        }
        let first = run.start + node.ahead_of_output;
        let buffered = node.after_fader_use == AfterFader::Buffered;
        match (send, edge.signal.reads_after_fader()) {
            (None, _) if buffered => add_planes(&node.after_fader, target, run),
            (None, _) => through_fader(node, target, run, add),
            (Some(gain), true) if buffered => {
                through_send(gain, &node.after_fader, target, first, run);
            }
            (Some(gain), true) => through_fader_and_send(node, gain, target, run),
            (Some(gain), false) => through_send(gain, &node.output, target, first, run),
        }
    }
}

pub(super) fn feed_delayed_taps(node: &mut MixNode, run: &mut BlockRun<'_, '_>, stages: Stages) {
    let buffered = node.after_fader_use == AfterFader::Buffered;
    if node.live && buffered {
        let mut after_fader = std::mem::take(&mut node.after_fader);
        through_fader(node, &mut after_fader, run, set);
        node.after_fader = after_fader;
    }
    let mut taps = std::mem::take(&mut node.delayed_taps);
    for tap in &mut taps {
        if !stages.run(tap.settling_lead) {
            continue;
        }
        if !node.live {
            for channel in 0..run.channels {
                tap.delayed[channel][..run.frames].fill(0.0);
            }
        } else if tap.after_fader && !buffered {
            through_fader(node, &mut tap.delayed, run, set);
        }
        let from_node = node.live && (buffered || !tap.after_fader);
        let source = if tap.after_fader {
            &node.after_fader
        } else {
            &node.output
        };
        let planes = source.iter().zip(&mut tap.delayed).enumerate();
        for (channel, (source, delayed)) in planes.take(run.channels) {
            let delayed = &mut delayed[..run.frames];
            if from_node {
                tap.line.process(channel, &source[..run.frames], delayed);
            } else {
                tap.line.process_in_place(channel, delayed);
            }
        }
        tap.line.advance(run.frames);
        tap.delayed_this_block = true;
    }
    node.delayed_taps = taps;
}
