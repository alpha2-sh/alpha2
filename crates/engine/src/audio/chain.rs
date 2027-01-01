use std::collections::HashMap;

use alpha2_audio::{
    Biquad, BiquadKind, ChannelLayout, Compressor, CompressorSettings, Controls, Delay, Detector,
    DetectorFilter, Ducker, Expander, ExpanderSettings, Matrix, ProcessCtx, Processor,
    ProcessorChain, SchroederReverb, SettlingHorizon,
};
use alpha2_model::{AudioEffect, Clip, ClipId, Domain, EqBandKind, MasterAudio};

use super::control::{self, ChainControl, Param, Retuned};
use super::graph::settle_taps_and_longest_reader_lead;
use super::{ClipChain, ClipSlot, Edge, MixNode};
use crate::EngineProject;

pub(super) fn master_chain_of(
    master: &MasterAudio,
    layout: ChannelLayout,
    sample_rate: u32,
    max_block: usize,
) -> (ProcessorChain, ChainLayout, ChainControl) {
    let mut chain = ProcessorChain::new(layout);
    let mut chain_layout = push_effects(&mut chain, &master.effects, sample_rate);
    chain.prepare(sample_rate, max_block);
    let control = ChainControl::new(std::mem::take(&mut chain_layout.retuned), &chain, max_block);
    (chain, chain_layout, control)
}

pub(super) fn slots_by_clip(nodes: &[MixNode]) -> HashMap<ClipId, (usize, usize)> {
    nodes
        .iter()
        .enumerate()
        .flat_map(|(bus, track)| {
            track
                .clips
                .iter()
                .enumerate()
                .map(move |(position, slot)| (slot.id.clone(), (bus, position)))
        })
        .collect()
}

/// One slot per clip. Chains are measured here and built when their clip is mixed.
pub(super) fn clip_slots(
    clips: &[Clip],
    snapshot: &EngineProject,
    layout: ChannelLayout,
    sample_rate: u32,
    max_block: usize,
) -> Vec<ClipSlot> {
    let positions: HashMap<&ClipId, usize> = clips
        .iter()
        .enumerate()
        .map(|(at, clip)| (&clip.id, at))
        .collect();
    clips
        .iter()
        .enumerate()
        .map(|(at, clip)| {
            let (first, effects) = running_effects(snapshot, clip);
            let chain_at = positions.get(first).copied().unwrap_or(at);
            ClipSlot {
                id: clip.id.clone(),
                chain_at,
                chain: (!effects.is_empty() && chain_at == at).then(|| {
                    // Built once to measure latency and history, then dropped.
                    let (chain, _) = clip_processors(effects, layout, sample_rate, max_block);
                    ClipChain {
                        effects: effects.to_vec(),
                        chain: None,
                        ran_in: 0,
                        latency: i64::from(chain.latency_samples()),
                        histories: Histories::of(&chain),
                        next_input: None,
                        lead: 0,
                    }
                }),
            }
        })
        .collect()
}

pub(super) fn running_effects<'a>(
    snapshot: &'a EngineProject,
    clip: &'a Clip,
) -> (&'a ClipId, &'a [AudioEffect]) {
    snapshot
        .index()
        .joined_sound(&clip.id)
        .map_or((&clip.id, &clip.audio.effects), |joined| {
            (joined.first_of_effects(), joined.effects())
        })
}

pub(super) fn clip_processors(
    effects: &[AudioEffect],
    layout: ChannelLayout,
    sample_rate: u32,
    max_block: usize,
) -> (ProcessorChain, ChainControl) {
    let mut chain = ProcessorChain::new(layout);
    let retuned = push_effects(&mut chain, effects, sample_rate).retuned;
    chain.prepare_nodes(sample_rate, max_block);
    let control = ChainControl::new(retuned, &chain, max_block);
    (chain, control)
}

#[derive(Clone, Copy)]
pub(super) struct Histories {
    exact: u32,
    live: u32,
}

impl Histories {
    fn of(chain: &ProcessorChain) -> Self {
        Self {
            exact: chain.history_samples(SettlingHorizon::Exact),
            live: chain.history_samples(SettlingHorizon::Live),
        }
    }

    const fn at(self, horizon: SettlingHorizon) -> u32 {
        match horizon {
            SettlingHorizon::Exact => self.exact,
            SettlingHorizon::Live => self.live,
        }
    }
}

pub(super) fn assign_leads(
    nodes: &mut [MixNode],
    (edges, nodes_sources_first): (&[Edge], &[usize]),
    master_lead: i64,
    settling: Settling,
) -> i64 {
    let mut longest = master_lead;
    for &index in nodes_sources_first.iter().rev() {
        let readers =
            settle_taps_and_longest_reader_lead(nodes, edges, (index, master_lead), settling);
        let bus = &mut nodes[index];
        bus.chain_lead = settling.lead(readers, bus.chain.history_samples(settling.horizon));
        longest = longest.max(bus.chain_lead);
        for clip in bus.clips.iter_mut().filter_map(|slot| slot.chain.as_mut()) {
            clip.lead = settling.lead(bus.chain_lead, clip.histories.at(settling.horizon));
            longest = longest.max(clip.lead);
        }
    }
    longest
}

#[derive(Clone, Copy)]
pub(super) struct Settling {
    pub(super) longest_lead: i64,
    pub(super) horizon: SettlingHorizon,
}

impl Settling {
    /// The lead of a stage with `history` feeding one with lead `downstream`. Never shorter than
    /// `downstream`, otherwise capped.
    pub(super) fn lead(self, downstream: i64, history: u32) -> i64 {
        downstream
            .saturating_add(i64::from(history))
            .min(self.longest_lead.max(downstream))
    }
}

/// Which stages a block runs. In a replay before a seek to `target`, a stage runs once its lead
/// has begun; otherwise all run.
#[derive(Clone, Copy)]
pub(super) struct Stages {
    pub(super) target: Option<i64>,
    pub(super) block_end: i64,
    pub(super) lookahead: i64,
}

impl Stages {
    pub(super) fn run(self, lead: i64) -> bool {
        self.target
            .is_none_or(|target| self.block_end > Self::start(target, lead, self.lookahead))
    }

    /// The output sample from which a stage with `lead` runs in the replay. As in
    /// `preroll_start`, history stops at timeline zero but the lookahead reaches before it.
    pub(super) fn start(target: i64, lead: i64, lookahead: i64) -> i64 {
        (target - lead).max(0).saturating_sub(lookahead)
    }
}

/// Every distinct stage lead, longest first.
pub(super) fn stage_leads(nodes: &[MixNode], master_lead: i64, limiter_lead: i64) -> Vec<i64> {
    let mut leads = vec![master_lead, limiter_lead];
    for bus in nodes {
        leads.push(bus.chain_lead);
        leads.extend(
            bus.clips
                .iter()
                .filter_map(|slot| slot.chain.as_ref())
                .map(|chain| chain.lead),
        );
    }
    leads.extend(
        nodes
            .iter()
            .flat_map(|node| &node.delayed_taps)
            .map(|tap| tap.settling_lead),
    );
    leads.sort_unstable_by(|a, b| b.cmp(a));
    leads.dedup();
    leads
}

pub(super) fn buffers(max_block: usize) -> [Vec<f32>; 2] {
    [vec![0.0; max_block], vec![0.0; max_block]]
}

pub(super) struct ChainLayout {
    pub(super) first_processor_of_effect: Vec<usize>,
    pub(super) key_slot_of_effect: Vec<Option<usize>>,
    pub(super) processors: usize,
    pub(super) retuned: Vec<Retuned>,
}

impl ChainLayout {
    pub(super) fn first_processor(&self, effect: usize) -> usize {
        self.first_processor_of_effect
            .get(effect)
            .copied()
            .unwrap_or(self.processors)
    }

    pub(super) fn key_slot(&self, effect: usize) -> Option<usize> {
        self.key_slot_of_effect.get(effect).copied().flatten()
    }

    pub(super) fn retune(&mut self, params: Vec<Param>) {
        if control::varies(&params) {
            self.retuned.push(Retuned {
                processor: self.processors,
                params,
            });
        }
    }
}

pub(super) fn push_effects(
    chain: &mut ProcessorChain,
    effects: &[AudioEffect],
    sample_rate: u32,
) -> ChainLayout {
    let mut build = ChainBuild {
        chain,
        sample_rate,
        layout: ChainLayout {
            first_processor_of_effect: Vec::with_capacity(effects.len()),
            key_slot_of_effect: Vec::with_capacity(effects.len()),
            processors: 0,
            retuned: Vec::new(),
        },
    };
    for effect in effects {
        build
            .layout
            .first_processor_of_effect
            .push(build.layout.processors);
        let key_slot = match effect {
            AudioEffect::Eq { bands } => {
                for band in bands {
                    build.band(band);
                }
                None
            }
            AudioEffect::Compressor { .. } => build.compressor(effect),
            AudioEffect::Expander { .. } => build.expander(effect),
            AudioEffect::Ducker {
                sidechain: _,
                threshold,
                depth_db,
                attack_ms,
                release_ms,
            } => {
                let params = vec![
                    Param::new(threshold, Domain::POSITIVE),
                    Param::new(depth_db, Domain::LEVEL_DB),
                ];
                let ducker = build.slowest(&params, |values| {
                    Ducker::new(values[0], values[1], *attack_ms, *release_ms)
                });
                build.push(ducker, params, Reads::ProgramAndKey)
            }
            AudioEffect::Delay {
                time_ms,
                feedback,
                mix,
            } => {
                let params = vec![
                    Param::new(feedback, Domain::DELAY_FEEDBACK),
                    Param::new(mix, Domain::UNIT),
                ];
                let delay =
                    build.slowest(&params, |values| Delay::new(*time_ms, values[0], values[1]));
                build.push(delay, params, Reads::Program)
            }
            AudioEffect::Reverb {
                room_size,
                damping,
                mix,
            } => {
                let params = vec![Param::new(mix, Domain::UNIT)];
                let reverb = build.slowest(&params, |values| {
                    SchroederReverb::new(*room_size, *damping, values[0])
                });
                build.push(reverb, params, Reads::Program)
            }
            AudioEffect::Matrix { left, right } => {
                let params: Vec<Param> = left
                    .iter()
                    .chain(right)
                    .map(|gain| Param::new(gain, Domain::MATRIX_GAIN))
                    .collect();
                let matrix = build.slowest(&params, |values| {
                    Matrix::new([values[0], values[1]], [values[2], values[3]])
                });
                build.push(matrix, params, Reads::Program)
            }
        };
        build.layout.key_slot_of_effect.push(key_slot);
    }
    build.layout
}

#[derive(Clone, Copy)]
enum Reads {
    Program,
    ProgramAndKey,
}

struct ChainBuild<'a> {
    chain: &'a mut ProcessorChain,
    sample_rate: u32,
    layout: ChainLayout,
}

impl ChainBuild<'_> {
    fn slowest<P: Processor>(&self, params: &[Param], make: impl Fn(&[f32]) -> P) -> P {
        control::slowest_to_settle(params, self.sample_rate, make)
    }

    fn push(
        &mut self,
        effect: impl Processor + 'static,
        params: Vec<Param>,
        reads: Reads,
    ) -> Option<usize> {
        let key_slot = match reads {
            Reads::Program => {
                self.chain
                    .push(effect)
                    .expect("a model effect reads one input per output");
                None
            }
            Reads::ProgramAndKey => Some(
                self.chain
                    .push_keyed(effect)
                    .expect("a keyed model effect reads its key as a second input"),
            ),
        };
        self.layout.retune(params);
        self.layout.processors += 1;
        key_slot
    }

    fn band(&mut self, band: &alpha2_model::EqBand) {
        let kind = biquad_kind(band.kind);
        let params = vec![
            Param::new(&band.frequency_hz, Domain::EQ_FREQUENCY_HZ),
            Param::new(&band.q, Domain::EQ_Q),
            Param::new(&band.gain_db, Domain::EQ_GAIN_DB),
        ];
        let filter = self.slowest(&params, |values| {
            Biquad::new(kind, values[0], values[1], values[2])
        });
        self.push(filter, params, Reads::Program);
    }

    fn compressor(&mut self, effect: &AudioEffect) -> Option<usize> {
        let AudioEffect::Compressor {
            threshold_db,
            ratio,
            knee_db,
            makeup_db,
            attack_ms,
            release_ms,
            lookahead_ms,
            detector,
            detector_filter,
            sidechain,
        } = effect
        else {
            return None;
        };
        let params = vec![
            Param::new(threshold_db, Domain::LEVEL_DB),
            Param::new(ratio, Domain::COMPRESSOR_RATIO),
            Param::new(knee_db, Domain::KNEE_DB),
            Param::new(makeup_db, Domain::MAKEUP_DB),
        ];
        let compressor = self.slowest(&params, |values| {
            Compressor::new(CompressorSettings {
                threshold_db: values[0],
                ratio: values[1],
                knee_db: values[2],
                makeup_db: values[3],
                attack_ms: *attack_ms,
                release_ms: *release_ms,
                lookahead_ms: *lookahead_ms,
                detector: match detector {
                    alpha2_model::Detector::Peak => Detector::Peak,
                    alpha2_model::Detector::Rms => Detector::Rms,
                },
                detector_filter: detector_filter.map(detector_filter_of),
            })
        });
        if sidechain.is_some() {
            self.push(compressor.keyed(), params, Reads::ProgramAndKey)
        } else {
            self.push(compressor, params, Reads::Program)
        }
    }

    fn expander(&mut self, effect: &AudioEffect) -> Option<usize> {
        let AudioEffect::Expander {
            threshold_db,
            ratio,
            range_db,
            attack_ms,
            hold_ms,
            release_ms,
            lookahead_ms,
            detector_filter,
            sidechain,
        } = effect
        else {
            return None;
        };
        let params = vec![
            Param::new(threshold_db, Domain::LEVEL_DB),
            Param::new(ratio, Domain::COMPRESSOR_RATIO),
            Param::new(range_db, Domain::EXPANDER_RANGE_DB),
        ];
        let expander = self.slowest(&params, |values| {
            Expander::new(ExpanderSettings {
                threshold_db: values[0],
                ratio: values[1],
                range_db: values[2],
                attack_ms: *attack_ms,
                hold_ms: *hold_ms,
                release_ms: *release_ms,
                lookahead_ms: *lookahead_ms,
                detector_filter: detector_filter.map(detector_filter_of),
            })
        });
        if sidechain.is_some() {
            self.push(expander.keyed(), params, Reads::ProgramAndKey)
        } else {
            self.push(expander, params, Reads::Program)
        }
    }
}

const fn biquad_kind(kind: EqBandKind) -> BiquadKind {
    match kind {
        EqBandKind::Peaking => BiquadKind::Peaking,
        EqBandKind::LowPass => BiquadKind::LowPass,
        EqBandKind::HighPass => BiquadKind::HighPass,
        EqBandKind::LowShelf => BiquadKind::LowShelf,
        EqBandKind::HighShelf => BiquadKind::HighShelf,
        EqBandKind::Notch => BiquadKind::Notch,
        EqBandKind::BandPass => BiquadKind::BandPass,
        EqBandKind::AllPass => BiquadKind::AllPass,
    }
}

const fn detector_filter_of(filter: alpha2_model::DetectorFilter) -> DetectorFilter {
    DetectorFilter {
        kind: biquad_kind(filter.kind),
        frequency_hz: filter.frequency_hz,
        q: filter.q,
    }
}

pub(super) fn process_block(
    chain: &mut ProcessorChain,
    ctx: &ProcessCtx,
    channels: usize,
    keys: &[[&[f32]; 2]],
    controls: &Controls<'_>,
    (input, output, frames): (&[Vec<f32>; 2], &mut [Vec<f32>; 2], usize),
) {
    match channels {
        1 => chain.process_controlled(
            ctx,
            &[&input[0][..frames]],
            keys,
            controls,
            &mut [&mut output[0][..frames]],
        ),
        2 => {
            let (left, right) = output.split_at_mut(1);
            chain.process_controlled(
                ctx,
                &[&input[0][..frames], &input[1][..frames]],
                keys,
                controls,
                &mut [&mut left[0][..frames], &mut right[0][..frames]],
            );
        }
        _ => {}
    }
}
