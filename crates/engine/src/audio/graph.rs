//! Builds the graph a renderer mixes: a node per track and bus, the edges between them, how far
//! each node leads the output and how long each stage settles.

use std::collections::HashMap;

use alpha2_audio::{ChannelLayout, Ducker, Processor, ProcessorChain};
use alpha2_model::{
    Animated, AudioAlignment, AudioEdgeKind, AudioEffect, AudioLiveness, AudioNode, AudioRouting,
    AudioSink, Project, Track, TrackId,
};

use super::edge::{AfterFader, DelayedTap, Edge, EdgeSignal, Input, Sink};
use super::{
    BusDucker, ClipSlot, MixNode, Settling, buffers, clip_slots, constant_value, push_effects,
};
use crate::EngineError;

pub(super) struct MixGraph {
    pub(super) nodes: Vec<MixNode>,
    pub(super) track_count: usize,
    pub(super) edges: Vec<Edge>,
    pub(super) buses_sources_first: Vec<usize>,
    pub(super) master_inputs: Vec<Input>,
    pub(super) nodes_with_delayed_taps: Vec<usize>,
    pub(super) tracks_feeding_taps: Vec<usize>,
    pub(super) node_of_track: HashMap<TrackId, usize>,
}

#[derive(Clone, Copy)]
struct Format {
    layout: ChannelLayout,
    sample_rate: u32,
    max_block: usize,
}

impl MixNode {
    fn new(
        track: Option<&Track>,
        (gain, pan): (&Animated<f32>, &Animated<f32>),
        effects: &[AudioEffect],
        format: Format,
    ) -> Self {
        let Format {
            layout,
            sample_rate,
            max_block,
        } = format;
        let mut chain = ProcessorChain::new(layout);
        push_effects(&mut chain, effects);
        chain.prepare(sample_rate, max_block);
        let latency = i64::from(chain.latency_samples());
        let ducker = track
            .and_then(|track| track.audio.ducking.as_ref())
            .map(|ducking| {
                let mut ducker = Ducker::new(
                    ducking.threshold,
                    ducking.depth_db,
                    ducking.attack_ms,
                    ducking.release_ms,
                );
                ducker.prepare(sample_rate, max_block);
                BusDucker {
                    ducker,
                    output: buffers(max_block),
                }
            });
        let clips: Vec<ClipSlot> = track.map_or_else(Vec::new, |track| {
            clip_slots(&track.clips, layout, sample_rate, max_block)
        });
        Self {
            track: track.map(|track| track.id.clone()),
            gain: gain.clone(),
            pan: pan.clone(),
            chain,
            ducker,
            sidechain: None,
            output: buffers(max_block),
            after_fader: [Vec::new(), Vec::new()],
            after_fader_use: AfterFader::AppliedByEachReader,
            delayed_taps: Vec::new(),
            live: false,
            ahead_of_output: 0,
            latency,
            clips,
            chain_lead: 0,
            ducker_lead: 0,
            processed: false,
            inputs: Vec::new(),
            outputs: Vec::new(),
        }
    }

    pub(super) fn feeds_taps(&self) -> bool {
        self.after_fader_use == AfterFader::Buffered || !self.delayed_taps.is_empty()
    }

    fn delayed_tap(&mut self, after_fader: bool, samples: usize, format: Format) -> usize {
        let shared = self
            .delayed_taps
            .iter()
            .position(|tap| tap.reads(after_fader, samples));
        shared.unwrap_or_else(|| {
            self.delayed_taps.push(DelayedTap::new(
                after_fader,
                samples,
                format.layout.channels(),
                format.max_block,
            ));
            self.delayed_taps.len() - 1
        })
    }
}

fn nodes_of(project: &Project, format: Format) -> (Vec<MixNode>, HashMap<TrackId, usize>) {
    let tracks = &project.timeline.tracks;
    let mut nodes = tracks
        .iter()
        .map(|track| {
            MixNode::new(
                Some(track),
                (&track.audio.gain, &track.audio.pan),
                &track.audio.effects,
                format,
            )
        })
        .chain(
            project
                .audio
                .buses
                .iter()
                .map(|bus| MixNode::new(None, (&bus.gain, &bus.pan), &bus.effects, format)),
        )
        .collect::<Vec<_>>();
    let node_of_track = tracks
        .iter()
        .enumerate()
        .map(|(index, track)| (track.id.clone(), index))
        .collect::<HashMap<_, _>>();
    for (node, track) in nodes.iter_mut().zip(tracks) {
        node.sidechain = track
            .audio
            .ducking
            .as_ref()
            .and_then(|ducking| node_of_track.get(&ducking.sidechain_track).copied());
    }
    (nodes, node_of_track)
}

struct Routed<'a> {
    project: &'a Project,
    routing: &'a AudioRouting,
    liveness: &'a AudioLiveness,
    alignment: &'a AudioAlignment,
}

impl Routed<'_> {
    fn index_of(&self, node: AudioNode) -> usize {
        match node {
            AudioNode::Track(track) => track,
            AudioNode::Bus(bus) => self.project.timeline.tracks.len() + bus,
        }
    }

    fn heard(&self, index: usize) -> bool {
        let tracks = &self.liveness.tracks;
        tracks
            .get(index)
            .copied()
            .unwrap_or_else(|| self.liveness.buses[index - tracks.len()])
    }

    fn connect_edges_and_master_inputs(
        &self,
        nodes: &mut [MixNode],
        format: Format,
    ) -> (Vec<Edge>, Vec<Input>) {
        let mut master_inputs = Vec::new();
        let mut edges = Vec::with_capacity(self.routing.edges.len());
        for (index, edge) in self.routing.edges.iter().enumerate() {
            let from = self.index_of(edge.from);
            let to = match edge.to {
                AudioSink::Master => Sink::Master,
                AudioSink::Bus(bus) => Sink::Node(self.index_of(AudioNode::Bus(bus))),
            };
            let signal = match edge.kind {
                AudioEdgeKind::Output => EdgeSignal::Output,
                AudioEdgeKind::Send(send) => {
                    let send = match edge.from {
                        AudioNode::Track(track) => {
                            &self.project.timeline.tracks[track].audio.sends[send]
                        }
                        AudioNode::Bus(bus) => &self.project.audio.buses[bus].sends[send],
                    };
                    EdgeSignal::Send {
                        gain: send.gain.clone(),
                        tap: send.tap,
                    }
                }
            };
            let live = self.liveness.edges[index];
            let lead = self.alignment.lead(edge.from);
            let waits = usize::try_from(lead - self.alignment.edge_needs[index]).unwrap_or(0);
            nodes[from].outputs.push(index);
            if live {
                let delayed_tap = (waits > 0)
                    .then(|| nodes[from].delayed_tap(signal.reads_after_fader(), waits, format));
                let input = Input {
                    edge: index,
                    from,
                    delayed_tap,
                };
                match to {
                    Sink::Master => master_inputs.push(input),
                    Sink::Node(node) => nodes[node].inputs.push(input),
                }
            }
            edges.push(Edge {
                to,
                signal,
                live,
                waits,
            });
        }
        (edges, master_inputs)
    }

    fn mark_processed(&self, nodes: &mut [MixNode]) {
        let keys_of_heard: Vec<Option<usize>> = nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                self.heard(index)
                    .then(|| node.active_sidechain(index))
                    .flatten()
            })
            .collect();
        for (index, node) in nodes.iter_mut().enumerate() {
            let unmuted_key = self
                .project
                .timeline
                .tracks
                .get(index)
                .is_some_and(|track| !track.audio.muted && keys_of_heard.contains(&Some(index)));
            node.processed = self.heard(index) || unmuted_key;
        }
    }
}

fn buffer_moving_faders_read_twice(nodes: &mut [MixNode], edges: &[Edge], max_block: usize) {
    for node in nodes {
        let undelayed = node
            .outputs
            .iter()
            .map(|&output| &edges[output])
            .filter(|edge| edge.live && edge.waits == 0 && edge.signal.reads_after_fader())
            .count();
        let delayed = node
            .delayed_taps
            .iter()
            .filter(|tap| tap.after_fader)
            .count();
        let moves = constant_value(&node.gain).is_none() || constant_value(&node.pan).is_none();
        if moves && undelayed + delayed > 1 {
            node.after_fader_use = AfterFader::Buffered;
            node.after_fader = buffers(max_block);
        }
    }
}

impl MixGraph {
    pub(super) fn new(
        project: &Project,
        layout: ChannelLayout,
        sample_rate: u32,
        max_block: usize,
        master_latency: i64,
    ) -> Result<Self, EngineError> {
        let routing = project
            .audio_routing()
            .map_err(|_| EngineError::InvalidAudioConfiguration)?;
        let liveness = routing.liveness(project);
        let format = Format {
            layout,
            sample_rate,
            max_block,
        };
        let track_count = project.timeline.tracks.len();
        let (mut nodes, node_of_track) = nodes_of(project, format);
        debug_assert!(
            nodes
                .iter()
                .enumerate()
                .all(|(index, node)| node.track.is_some() == (index < track_count)),
            "track nodes come first"
        );

        let index_of = |node: AudioNode| match node {
            AudioNode::Track(track) => track,
            AudioNode::Bus(bus) => track_count + bus,
        };
        let samples = |latency: i64| u64::try_from(latency).unwrap_or(0);
        let alignment = routing.alignment(|node| {
            samples(node.map_or(master_latency, |node| nodes[index_of(node)].latency))
        });
        for &node in &routing.order {
            nodes[index_of(node)].ahead_of_output =
                i64::try_from(alignment.lead(node)).unwrap_or(i64::MAX);
        }
        let routed = Routed {
            project,
            routing: &routing,
            liveness: &liveness,
            alignment: &alignment,
        };
        let (edges, master_inputs) = routed.connect_edges_and_master_inputs(&mut nodes, format);
        routed.mark_processed(&mut nodes);
        buffer_moving_faders_read_twice(&mut nodes, &edges, max_block);

        Ok(Self {
            track_count,
            buses_sources_first: routing
                .order
                .iter()
                .filter(|node| matches!(node, AudioNode::Bus(_)))
                .map(|&node| index_of(node))
                .collect(),
            master_inputs,
            nodes_with_delayed_taps: (0..nodes.len())
                .filter(|&node| !nodes[node].delayed_taps.is_empty())
                .collect(),
            tracks_feeding_taps: (0..track_count)
                .filter(|&track| nodes[track].feeds_taps())
                .collect(),
            node_of_track,
            edges,
            nodes,
        })
    }

    pub(super) fn longest_read_lead(&self, master_latency: i64) -> i64 {
        self.nodes[..self.track_count]
            .iter()
            .map(|track| {
                track.ahead_of_output
                    + track.latency
                    + track
                        .clips
                        .iter()
                        .filter_map(|slot| slot.chain.as_ref())
                        .map(|chain| chain.latency)
                        .max()
                        .unwrap_or(0)
            })
            .max()
            .unwrap_or(master_latency)
    }

    pub(super) fn settle_taps_and_longest_reader_lead(
        &mut self,
        node: usize,
        master_lead: i64,
        settling: Settling,
    ) -> i64 {
        let mut longest = 0;
        for position in 0..self.nodes[node].outputs.len() {
            let edge = &self.edges[self.nodes[node].outputs[position]];
            let consumer_lead = match edge.to {
                Sink::Master => master_lead,
                Sink::Node(consumer) => self.nodes[consumer].chain_lead,
            };
            let (live, after_fader, waits) =
                (edge.live, edge.signal.reads_after_fader(), edge.waits);
            let tap = self.nodes[node]
                .delayed_taps
                .iter_mut()
                .find(|tap| live && tap.reads(after_fader, waits));
            longest = longest.max(match tap {
                Some(tap) => {
                    let history = u32::try_from(tap.samples()).unwrap_or(u32::MAX);
                    tap.settling_lead =
                        tap.settling_lead.max(settling.lead(consumer_lead, history));
                    tap.settling_lead
                }
                None => consumer_lead,
            });
        }
        longest
    }
}
