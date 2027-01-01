//! Builds the graph a renderer mixes: a node per track and bus, the edges between them, how far
//! each node leads the output and how long each stage settles.

use std::collections::HashMap;

use alpha2_audio::{ChannelLayout, ProcessorChain};
use alpha2_model::{
    Animated, AudioAlignment, AudioEdgeKind, AudioEffect, AudioLiveness, AudioNode, AudioNodeRef,
    AudioRouting, AudioSink, Project, Track, TrackId,
};

use super::edge::{AfterFader, DelayedTap, Edge, EdgeSignal, Input, KeyInput, Sink};
use super::{
    AudioTap, ChainControl, ChainLayout, ClipSlot, MAX_AUDIO_TAPS, MixNode, Settling, TapPoint,
    buffers, clip_slots, constant_value, push_effects,
};
use crate::{EngineError, EngineProject};

pub(super) struct MixGraph {
    pub(super) nodes: Vec<MixNode>,
    pub(super) track_count: usize,
    pub(super) edges: Vec<Edge>,
    pub(super) nodes_sources_first: Vec<usize>,
    pub(super) master_inputs: Vec<Input>,
    pub(super) master_keys: Vec<KeyInput>,
    pub(super) nodes_with_delayed_taps: Vec<usize>,
    pub(super) node_of_track: HashMap<TrackId, usize>,
    pub(super) host_taps: Vec<Input>,
}

#[derive(Clone, Copy)]
pub(super) struct Format {
    pub(super) layout: ChannelLayout,
    pub(super) sample_rate: u32,
    pub(super) max_block: usize,
}

pub(super) struct MasterChain<'a> {
    pub(super) chain: &'a ProcessorChain,
    pub(super) layout: &'a ChainLayout,
}

impl MixNode {
    fn new(
        id: AudioNodeRef,
        track: Option<(&Track, &EngineProject)>,
        (gain, pan): (&Animated<f32>, &Animated<f32>),
        effects: &[AudioEffect],
        format: Format,
    ) -> (Self, ChainLayout) {
        let Format {
            layout,
            sample_rate,
            max_block,
        } = format;
        let mut chain = ProcessorChain::new(layout);
        let mut chain_layout = push_effects(&mut chain, effects, sample_rate);
        chain.prepare(sample_rate, max_block);
        let control =
            ChainControl::new(std::mem::take(&mut chain_layout.retuned), &chain, max_block);
        let latency = i64::from(chain.latency_samples());
        let clips: Vec<ClipSlot> = track.map_or_else(Vec::new, |(track, snapshot)| {
            clip_slots(&track.clips, snapshot, layout, sample_rate, max_block)
        });
        let node = Self {
            id,
            track: track.map(|(track, _)| track.id.clone()),
            gain: gain.clone(),
            pan: pan.clone(),
            chain,
            control,
            keys: Vec::new(),
            output: buffers(max_block),
            after_fader: [Vec::new(), Vec::new()],
            after_fader_use: AfterFader::AppliedByEachReader,
            delayed_taps: Vec::new(),
            live: false,
            ahead_of_output: 0,
            latency,
            clips,
            chain_lead: 0,
            processed: false,
            inputs: Vec::new(),
            outputs: Vec::new(),
        };
        (node, chain_layout)
    }

    pub(super) fn feeds_taps(&self) -> bool {
        self.after_fader_use == AfterFader::BufferedForUndelayedReaders
            || !self.delayed_taps.is_empty()
    }

    fn delayed_tap(&mut self, samples: usize, format: Format) -> usize {
        let shared = self
            .delayed_taps
            .iter()
            .position(|tap| tap.samples() == samples);
        shared.unwrap_or_else(|| {
            self.delayed_taps.push(DelayedTap::new(
                samples,
                format.layout.channels(),
                format.max_block,
            ));
            self.delayed_taps.len() - 1
        })
    }
}

fn nodes_of(snapshot: &EngineProject, format: Format) -> (Vec<MixNode>, Vec<ChainLayout>) {
    let project = snapshot.project();
    let tracks = project.timeline.tracks.iter().map(|track| {
        MixNode::new(
            AudioNodeRef::Track(track.id.clone()),
            Some((track, snapshot)),
            (&track.audio.gain, &track.audio.pan),
            &track.audio.effects,
            format,
        )
    });
    let buses = project.audio.buses.iter().map(|bus| {
        MixNode::new(
            AudioNodeRef::Bus(bus.id.clone()),
            None,
            (&bus.gain, &bus.pan),
            &bus.effects,
            format,
        )
    });
    tracks.chain(buses).unzip()
}

struct Routed<'a> {
    project: &'a Project,
    routing: &'a AudioRouting,
    liveness: &'a AudioLiveness,
    alignment: &'a AudioAlignment,
    chain_layouts: &'a [ChainLayout],
    master: &'a MasterChain<'a>,
}

struct Connected {
    edges: Vec<Edge>,
    master_inputs: Vec<Input>,
    master_keys: Vec<KeyInput>,
    host_taps: Vec<Input>,
}

impl Routed<'_> {
    fn index_of(&self, node: AudioNode) -> usize {
        match node {
            AudioNode::Track(track) => track,
            AudioNode::Bus(bus) => self.project.timeline.tracks.len() + bus,
        }
    }

    fn signal(&self, from: AudioNode, kind: AudioEdgeKind) -> EdgeSignal {
        match kind {
            AudioEdgeKind::Output => EdgeSignal::Output,
            AudioEdgeKind::Key => EdgeSignal::Key,
            AudioEdgeKind::Send(send) => {
                let send = match from {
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
        }
    }

    fn connect(&self, nodes: &mut [MixNode], format: Format) -> Connected {
        let mut connected = Connected {
            edges: Vec::with_capacity(self.routing.edges.len()),
            master_inputs: Vec::new(),
            master_keys: Vec::new(),
            host_taps: Vec::new(),
        };
        for (index, edge) in self.routing.edges.iter().enumerate() {
            let from = self.index_of(edge.from);
            let consumer = edge.to.consumer().map(|consumer| self.index_of(consumer));
            let signal = self.signal(edge.from, edge.kind);
            let live = self.liveness.edges[index];
            let lead = self.alignment.lead(edge.from);
            let waits = usize::try_from(lead - self.alignment.edge_needs[index]).unwrap_or(0);
            nodes[from].outputs.push(index);
            if live {
                let delayed_tap = (waits > 0).then(|| nodes[from].delayed_tap(waits, format));
                let input = Input {
                    edge: index,
                    from,
                    delayed_tap,
                };
                if let AudioSink::Key { effect, .. } = edge.to {
                    let layout =
                        consumer.map_or(self.master.layout, |node| &self.chain_layouts[node]);
                    let keys = match consumer {
                        Some(node) => &mut nodes[node].keys,
                        None => &mut connected.master_keys,
                    };
                    keys.extend(layout.key_slot(effect).map(|slot| KeyInput { input, slot }));
                } else {
                    match consumer {
                        Some(node) => nodes[node].inputs.push(input),
                        None => connected.master_inputs.push(input),
                    }
                }
            }
            connected.edges.push(Edge {
                to: consumer.map_or(Sink::Master, Sink::Node),
                signal,
                live,
                waits,
            });
        }
        connected
    }

    fn connect_host_taps(
        &self,
        taps: &[(AudioNode, TapPoint)],
        nodes: &mut [MixNode],
        connected: &mut Connected,
        format: Format,
    ) {
        for &(node, point) in taps {
            let from = self.index_of(node);
            let index = connected.edges.len();
            let live = nodes[from].processed;
            let waits = usize::try_from(self.alignment.lead(node)).unwrap_or(0);
            nodes[from].outputs.push(index);
            connected.host_taps.push(Input {
                edge: index,
                from,
                delayed_tap: (live && waits > 0).then(|| nodes[from].delayed_tap(waits, format)),
            });
            connected.edges.push(Edge {
                to: Sink::HostTap,
                signal: match point {
                    TapPoint::PostFader => EdgeSignal::Output,
                    TapPoint::PreFader => EdgeSignal::BeforeFader,
                },
                live,
                waits,
            });
        }
    }

    fn mark_processed(&self, nodes: &mut [MixNode]) {
        let tracks = &self.liveness.processed_tracks;
        let processed = tracks.iter().chain(&self.liveness.processed_buses);
        for (node, &processed) in nodes.iter_mut().zip(processed) {
            node.processed = processed;
        }
    }
}

fn tapped_nodes(
    project: &Project,
    taps: &[AudioTap],
) -> Result<Vec<(AudioNode, TapPoint)>, EngineError> {
    if taps.len() > MAX_AUDIO_TAPS {
        return Err(EngineError::InvalidAudioConfiguration);
    }
    taps.iter()
        .map(|tap| {
            let node = match &tap.node {
                AudioNodeRef::Track(id) => project
                    .timeline
                    .tracks
                    .iter()
                    .position(|track| track.id == *id)
                    .map(AudioNode::Track),
                AudioNodeRef::Bus(id) => project
                    .audio
                    .buses
                    .iter()
                    .position(|bus| bus.id == *id)
                    .map(AudioNode::Bus),
            };
            node.map(|node| (node, tap.point))
                .ok_or(EngineError::InvalidAudioConfiguration)
        })
        .collect()
}

fn buffer_moving_faders_read_twice(nodes: &mut [MixNode], edges: &[Edge], max_block: usize) {
    for node in nodes {
        let undelayed_readers = node
            .outputs
            .iter()
            .map(|&output| &edges[output])
            .filter(|edge| edge.live && edge.waits == 0 && edge.signal.reads_after_fader())
            .count();
        let moves = constant_value(&node.gain).is_none() || constant_value(&node.pan).is_none();
        if moves && undelayed_readers > 1 {
            node.after_fader_use = AfterFader::BufferedForUndelayedReaders;
            node.after_fader = buffers(max_block);
        }
    }
}

impl MixGraph {
    pub(super) fn new(
        snapshot: &EngineProject,
        format: Format,
        master: &MasterChain<'_>,
        taps: &[AudioTap],
    ) -> Result<Self, EngineError> {
        let project = snapshot.project();
        let routing = project
            .audio_routing()
            .map_err(|_| EngineError::InvalidAudioConfiguration)?;
        let tapped = tapped_nodes(project, taps)?;
        let liveness = routing.liveness_tapped(
            project,
            &tapped.iter().map(|&(node, _)| node).collect::<Vec<_>>(),
        );
        let track_count = project.timeline.tracks.len();
        let (mut nodes, chain_layouts) = nodes_of(snapshot, format);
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
        let alignment = routing.alignment(|node, from_effect| {
            u64::from(match node {
                None => master
                    .chain
                    .latency_from(master.layout.first_processor(from_effect)),
                Some(node) => {
                    let node = index_of(node);
                    nodes[node]
                        .chain
                        .latency_from(chain_layouts[node].first_processor(from_effect))
                }
            })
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
            chain_layouts: &chain_layouts,
            master,
        };
        let mut connected = routed.connect(&mut nodes, format);
        routed.mark_processed(&mut nodes);
        routed.connect_host_taps(&tapped, &mut nodes, &mut connected, format);
        buffer_moving_faders_read_twice(&mut nodes, &connected.edges, format.max_block);

        Ok(Self {
            track_count,
            nodes_sources_first: routing.order.iter().map(|&node| index_of(node)).collect(),
            master_inputs: connected.master_inputs,
            master_keys: connected.master_keys,
            nodes_with_delayed_taps: (0..nodes.len())
                .filter(|&node| !nodes[node].delayed_taps.is_empty())
                .collect(),
            node_of_track: project
                .timeline
                .tracks
                .iter()
                .enumerate()
                .map(|(index, track)| (track.id.clone(), index))
                .collect(),
            edges: connected.edges,
            host_taps: connected.host_taps,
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
}

pub(super) fn settle_taps_and_longest_reader_lead(
    nodes: &mut [MixNode],
    edges: &[Edge],
    (node, master_lead): (usize, i64),
    settling: Settling,
) -> i64 {
    for tap in &mut nodes[node].delayed_taps {
        tap.settling_lead = 0;
    }
    let mut longest = 0;
    for position in 0..nodes[node].outputs.len() {
        let edge = &edges[nodes[node].outputs[position]];
        let consumer_lead = match edge.to {
            Sink::Master => master_lead,
            Sink::Node(consumer) => nodes[consumer].chain_lead,
            Sink::HostTap => 0,
        };
        let (live, waits) = (edge.live, edge.waits);
        let tap = nodes[node]
            .delayed_taps
            .iter_mut()
            .find(|tap| live && tap.samples() == waits);
        longest = longest.max(match tap {
            Some(tap) => {
                let history = u32::try_from(tap.samples()).unwrap_or(u32::MAX);
                tap.settling_lead = tap.settling_lead.max(settling.lead(consumer_lead, history));
                tap.settling_lead
            }
            None => consumer_lead,
        });
    }
    longest
}
