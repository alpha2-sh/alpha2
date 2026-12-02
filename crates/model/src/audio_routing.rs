//! The graph that outputs, sends and effect keys form between tracks, buses and the master, as
//! validation, the effect budget and a mixer all read it.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use crate::{AudioEffect, AudioNodeRef, AudioSend, BusId, ModelError, Project};

/// A track or a bus, by position.
#[derive(Copy, Clone, Debug, Eq, Hash, PartialEq)]
pub enum AudioNode {
    /// A track, by its position in the timeline.
    Track(usize),
    /// A bus, by its position in `audio.buses`.
    Bus(usize),
}

/// What an edge feeds.
#[derive(Copy, Clone, Debug, Eq, Hash, PartialEq)]
pub enum AudioSink {
    /// The master sum.
    Master,
    /// The input sum of the bus at this position of `audio.buses`.
    Bus(usize),
    /// The key of the effect at position `effect` in the chain of `node`, or of the master for
    /// `None`.
    Key {
        /// The track or bus whose effect it is.
        node: Option<AudioNode>,
        /// The effect's position in the chain.
        effect: usize,
    },
}

impl AudioSink {
    /// The track or bus that reads the edge; `None` is the master.
    #[must_use]
    pub const fn consumer(self) -> Option<AudioNode> {
        match self {
            Self::Master => None,
            Self::Bus(bus) => Some(AudioNode::Bus(bus)),
            Self::Key { node, .. } => node,
        }
    }

    const fn enters_chain_at(self) -> usize {
        match self {
            Self::Master | Self::Bus(_) => 0,
            Self::Key { effect, .. } => effect,
        }
    }
}

/// Which of its source's signals an edge carries.
#[derive(Copy, Clone, Debug, Eq, Hash, PartialEq)]
pub enum AudioEdgeKind {
    /// The source's output, after its fader and pan.
    Output,
    /// The send at this position of the source's `sends`.
    Send(usize),
    /// The source's signal after its effects and before its fader and pan, as an effect's key.
    Key,
}

/// One connection of the routing graph.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct AudioEdge {
    /// The track or bus the signal comes from.
    pub from: AudioNode,
    /// What it feeds.
    pub to: AudioSink,
    /// Which signal of `from` it carries.
    pub kind: AudioEdgeKind,
}

/// A project's audio routing: every edge, and an order in which each node comes after the nodes
/// that feed or key it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AudioRouting {
    /// Every track and bus, each after the nodes that feed or key it; among those ready, tracks
    /// in timeline order before buses in document order.
    pub order: Vec<AudioNode>,
    /// Every edge, grouped by the node that reads it (tracks in timeline order, buses in
    /// document order, then the master). In one group the edges a sum adds come first, in the
    /// order it adds them: from tracks in timeline order, then from buses in document order; for
    /// one source, its output before its sends in their order. Keys follow by effect position.
    pub edges: Vec<AudioEdge>,
}

/// Where each node's signal sits ahead of the mix output, in the unit its latencies were given
/// in (see [`AudioRouting::alignment`]).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AudioAlignment {
    /// How far ahead of the output each track's effect chain output is, by timeline position.
    pub track_leads: Vec<u64>,
    /// The same for each bus, by position in `audio.buses`.
    pub bus_leads: Vec<u64>,
    /// How far ahead of the output each edge's consumer reads it, parallel to
    /// [`AudioRouting::edges`]. An edge waits for its source's lead less this.
    pub edge_needs: Vec<u64>,
}

/// Which edges carry signal and which nodes a mixer runs, under mute and solo (see
/// [`AudioRouting::liveness`]).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AudioLiveness {
    /// Whether each edge carries signal, parallel to [`AudioRouting::edges`].
    pub edges: Vec<bool>,
    /// Whether each track reaches the master over live outputs and sends, by timeline position.
    pub tracks: Vec<bool>,
    /// The same for each bus, by position in `audio.buses`.
    pub buses: Vec<bool>,
    /// Whether each track is mixed: it is heard, or it forms the key of an effect that runs.
    pub processed_tracks: Vec<bool>,
    /// The same for each bus.
    pub processed_buses: Vec<bool>,
}

impl AudioAlignment {
    /// How far ahead of the output `node`'s effect chain output is.
    #[must_use]
    pub fn lead(&self, node: AudioNode) -> u64 {
        match node {
            AudioNode::Track(track) => self.track_leads[track],
            AudioNode::Bus(bus) => self.bus_leads[bus],
        }
    }
}

impl AudioRouting {
    fn track_count(&self) -> usize {
        self.order
            .iter()
            .filter(|node| matches!(node, AudioNode::Track(_)))
            .count()
    }

    fn edges_by_source(&self, tracks: usize) -> Vec<Vec<usize>> {
        let mut edges_from = vec![Vec::new(); self.order.len()];
        for (index, edge) in self.edges.iter().enumerate() {
            edges_from[node_index(edge.from, tracks)].push(index);
        }
        edges_from
    }

    /// Aligns every path to the output, given the delay of each effect chain: `chain_latency`
    /// of the chain of a track or bus, or of the master for `None`, from the effect at the given
    /// position to its end.
    ///
    /// A consumer reads an edge ahead of the output by its own lead (none for the master) plus
    /// the latency of its chain from where the edge enters it: the start for an output or a
    /// send, the keyed effect for a key. A node's lead is the largest such need among its edges,
    /// so its longest path is read directly and each shorter one waits for the difference.
    #[must_use]
    pub fn alignment(
        &self,
        chain_latency: impl Fn(Option<AudioNode>, usize) -> u64,
    ) -> AudioAlignment {
        let tracks = self.track_count();
        let mut alignment = AudioAlignment {
            track_leads: vec![0; tracks],
            bus_leads: vec![0; self.order.len() - tracks],
            edge_needs: vec![0; self.edges.len()],
        };
        let edges_from = self.edges_by_source(tracks);
        for &node in self.order.iter().rev() {
            let mut lead = 0;
            for &index in &edges_from[node_index(node, tracks)] {
                let to = self.edges[index].to;
                let consumer = to.consumer();
                let need = consumer
                    .map_or(0, |consumer| alignment.lead(consumer))
                    .saturating_add(chain_latency(consumer, to.enters_chain_at()));
                alignment.edge_needs[index] = need;
                lead = lead.max(need);
            }
            match node {
                AudioNode::Track(track) => alignment.track_leads[track] = lead,
                AudioNode::Bus(bus) => alignment.bus_leads[bus] = lead,
            }
        }
        alignment
    }

    /// Which edges of `project`, whose routing this is, carry signal, and which nodes are mixed.
    ///
    /// A muted track or bus feeds and keys nothing. With nothing soloed every other output and
    /// send is live. Otherwise one is live when its source is soloed or fed by a soloed node, or
    /// its consumer is soloed or feeds one; the master is neither, so it hears a node only
    /// through the first rule. An output or send into a bus that reaches the master over no live
    /// edge is not live either.
    ///
    /// Solo does not silence a key: a key is live when its source is unmuted and the keyed
    /// effect runs, and a node mixed only to form a key takes every unmuted input. A bus that is
    /// both heard under a solo and a key carries what the solo leaves it.
    #[must_use]
    pub fn liveness(&self, project: &Project) -> AudioLiveness {
        self.liveness_tapped(project, &[])
    }

    /// [`Self::liveness`] when a host also reads the signal of each node in `tapped`: an
    /// unmuted tapped node is mixed whatever is soloed, taking every unmuted input as a node
    /// that forms a key does.
    #[must_use]
    pub fn liveness_tapped(&self, project: &Project, tapped: &[AudioNode]) -> AudioLiveness {
        let tracks = project.timeline.tracks.len();
        let flags = |of_track: fn(&crate::TrackAudio) -> bool,
                     of_bus: fn(&crate::AudioBus) -> bool| {
            project
                .timeline
                .tracks
                .iter()
                .map(|track| of_track(&track.audio))
                .chain(project.audio.buses.iter().map(of_bus))
                .collect::<Vec<_>>()
        };
        let muted = flags(|track| track.muted, |bus| bus.muted);
        let soloed = flags(|track| track.solo, |bus| bus.solo);
        let any_solo = soloed.contains(&true);
        let edges_from = self.edges_by_source(tracks);
        let summed_by = |edge: usize| match self.edges[edge].to {
            AudioSink::Bus(bus) => Some(tracks + bus),
            AudioSink::Master | AudioSink::Key { .. } => None,
        };

        let mut fed_by_solo = soloed.clone();
        for &node in &self.order {
            let node = node_index(node, tracks);
            if fed_by_solo[node] {
                for bus in edges_from[node].iter().filter_map(|&edge| summed_by(edge)) {
                    fed_by_solo[bus] = true;
                }
            }
        }
        let mut feeds_solo = soloed;
        let mut heard = vec![false; muted.len()];
        let mut processed = vec![false; muted.len()];
        for &node in tapped {
            let node = node_index(node, tracks);
            if let Some(read) = processed.get_mut(node) {
                *read = !muted[node];
            }
        }
        let mut live = vec![false; self.edges.len()];
        for &node in self.order.iter().rev() {
            let node = node_index(node, tracks);
            if edges_from[node]
                .iter()
                .filter_map(|&edge| summed_by(edge))
                .any(|bus| feeds_solo[bus])
            {
                feeds_solo[node] = true;
            }
            for &edge in &edges_from[node] {
                let to = self.edges[edge].to;
                let consumer = to.consumer().map(|consumer| node_index(consumer, tracks));
                if matches!(to, AudioSink::Key { .. }) {
                    live[edge] = !muted[node] && consumer.is_none_or(|keyed| processed[keyed]);
                } else {
                    let in_solo = !any_solo
                        || fed_by_solo[node]
                        || consumer.is_some_and(|bus| feeds_solo[bus]);
                    let audible = in_solo && consumer.is_none_or(|bus| heard[bus]);
                    let forms_a_key = consumer.is_some_and(|bus| processed[bus] && !heard[bus]);
                    live[edge] = !muted[node] && (audible || forms_a_key);
                    heard[node] |= !muted[node] && audible;
                }
                processed[node] |= live[edge];
            }
        }
        let processed_buses = processed.split_off(tracks);
        let buses = heard.split_off(tracks);
        AudioLiveness {
            edges: live,
            tracks: heard,
            buses,
            processed_tracks: processed,
            processed_buses,
        }
    }
}

const fn node_index(node: AudioNode, tracks: usize) -> usize {
    match node {
        AudioNode::Track(track) => track,
        AudioNode::Bus(bus) => tracks + bus,
    }
}

impl Project {
    /// Resolves every output, send and effect key into the routing graph.
    ///
    /// # Errors
    /// Returns [`ModelError::DuplicateAudioBus`] for a bus id used twice,
    /// [`ModelError::UnknownAudioBus`] for an output or send that names no bus,
    /// [`ModelError::UnknownAudioSidechain`] for a key that names no track or bus, and
    /// [`ModelError::AudioRoutingCycle`] when a track or bus feeds or keys itself, directly or
    /// through others.
    pub fn audio_routing(&self) -> Result<AudioRouting, ModelError> {
        let tracks = &self.timeline.tracks;
        let buses = &self.audio.buses;
        let mut bus_positions = HashMap::with_capacity(buses.len());
        for (position, bus) in buses.iter().enumerate() {
            if bus_positions.insert(&bus.id, position).is_some() {
                return Err(ModelError::DuplicateAudioBus {
                    bus: bus.id.clone(),
                });
            }
        }
        let mut track_positions = HashMap::with_capacity(tracks.len());
        for (position, track) in tracks.iter().enumerate() {
            track_positions.entry(&track.id).or_insert(position);
        }

        let mut edges = Vec::with_capacity(tracks.len() + buses.len());
        let mut connect = |from: AudioNode, output: Option<&BusId>, sends: &[AudioSend]| {
            let sink = |bus: &BusId| {
                bus_positions
                    .get(bus)
                    .map(|&position| AudioSink::Bus(position))
                    .ok_or_else(|| ModelError::UnknownAudioBus {
                        from: self.audio_node_ref(from),
                        bus: bus.clone(),
                    })
            };
            edges.push(AudioEdge {
                from,
                to: output.map_or(Ok(AudioSink::Master), sink)?,
                kind: AudioEdgeKind::Output,
            });
            for (index, send) in sends.iter().enumerate() {
                edges.push(AudioEdge {
                    from,
                    to: sink(&send.to)?,
                    kind: AudioEdgeKind::Send(index),
                });
            }
            Ok::<(), ModelError>(())
        };
        for (position, track) in tracks.iter().enumerate() {
            connect(
                AudioNode::Track(position),
                track.audio.output.as_ref(),
                &track.audio.sends,
            )?;
        }
        for (position, bus) in buses.iter().enumerate() {
            connect(AudioNode::Bus(position), bus.output.as_ref(), &bus.sends)?;
        }

        let mut key = |node: Option<AudioNode>, effects: &[AudioEffect]| {
            for (effect, sidechain) in effects
                .iter()
                .enumerate()
                .filter_map(|(effect, settings)| Some((effect, settings.sidechain()?)))
            {
                let from = match sidechain {
                    AudioNodeRef::Track(track) => {
                        track_positions.get(track).copied().map(AudioNode::Track)
                    }
                    AudioNodeRef::Bus(bus) => bus_positions.get(bus).copied().map(AudioNode::Bus),
                };
                edges.push(AudioEdge {
                    from: from.ok_or_else(|| ModelError::UnknownAudioSidechain {
                        owner: node.map(|node| self.audio_node_ref(node)),
                        sidechain: sidechain.clone(),
                    })?,
                    to: AudioSink::Key { node, effect },
                    kind: AudioEdgeKind::Key,
                });
            }
            Ok::<(), ModelError>(())
        };
        for (position, track) in tracks.iter().enumerate() {
            key(Some(AudioNode::Track(position)), &track.audio.effects)?;
        }
        for (position, bus) in buses.iter().enumerate() {
            key(Some(AudioNode::Bus(position)), &bus.effects)?;
        }
        key(None, &self.audio.effects)?;

        edges.sort_by_key(|edge| {
            let consumer = match edge.to.consumer() {
                Some(AudioNode::Track(track)) => (0, track),
                Some(AudioNode::Bus(bus)) => (1, bus),
                None => (2, 0),
            };
            let source = match edge.from {
                AudioNode::Track(track) => (0, track),
                AudioNode::Bus(bus) => (1, bus),
            };
            let within_consumer = match (edge.kind, edge.to) {
                (AudioEdgeKind::Output, _) => (0, source, 0),
                (AudioEdgeKind::Send(send), _) => (0, source, 1 + send),
                (AudioEdgeKind::Key, to) => (1, (0, to.enters_chain_at()), 0),
            };
            (consumer, within_consumer)
        });

        let order = self.audio_node_order(&edges)?;
        Ok(AudioRouting { order, edges })
    }

    fn audio_node_order(&self, edges: &[AudioEdge]) -> Result<Vec<AudioNode>, ModelError> {
        let tracks = self.timeline.tracks.len();
        let nodes = tracks + self.audio.buses.len();
        let node_at = |index: usize| {
            if index < tracks {
                AudioNode::Track(index)
            } else {
                AudioNode::Bus(index - tracks)
            }
        };

        let mut waiting = vec![0_usize; nodes];
        let mut consumers: Vec<Vec<usize>> = vec![Vec::new(); nodes];
        for edge in edges {
            if let Some(consumer) = edge.to.consumer() {
                let consumer = node_index(consumer, tracks);
                waiting[consumer] += 1;
                consumers[node_index(edge.from, tracks)].push(consumer);
            }
        }
        let mut ready = (0..nodes)
            .filter(|&node| waiting[node] == 0)
            .map(Reverse)
            .collect::<BinaryHeap<_>>();
        let mut order = Vec::with_capacity(nodes);
        while let Some(Reverse(node)) = ready.pop() {
            order.push(node_at(node));
            for &consumer in &consumers[node] {
                waiting[consumer] -= 1;
                if waiting[consumer] == 0 {
                    ready.push(Reverse(consumer));
                }
            }
        }
        if order.len() == nodes {
            return Ok(order);
        }

        let first = first_on_a_cycle(&waiting, &consumers);
        Err(ModelError::AudioRoutingCycle {
            node: self.audio_node_ref(node_at(first)),
        })
    }

    /// The id of the track or bus at `node`.
    ///
    /// # Panics
    /// Panics when `node` is past the last track or bus.
    #[must_use]
    pub fn audio_node_ref(&self, node: AudioNode) -> AudioNodeRef {
        match node {
            AudioNode::Track(track) => AudioNodeRef::Track(self.timeline.tracks[track].id.clone()),
            AudioNode::Bus(bus) => AudioNodeRef::Bus(self.audio.buses[bus].id.clone()),
        }
    }
}

fn first_on_a_cycle(suppliers_not_ordered: &[usize], consumers: &[Vec<usize>]) -> usize {
    let nodes = suppliers_not_ordered.len();
    let mut left = suppliers_not_ordered
        .iter()
        .map(|&count| count > 0)
        .collect::<Vec<_>>();
    let mut feeds = (0..nodes)
        .map(|node| {
            consumers[node]
                .iter()
                .filter(|&&consumer| left[consumer])
                .count()
        })
        .collect::<Vec<_>>();
    let mut suppliers: Vec<Vec<usize>> = vec![Vec::new(); nodes];
    for (node, consumers) in consumers.iter().enumerate() {
        for &consumer in consumers {
            suppliers[consumer].push(node);
        }
    }
    let mut feeding_nothing = (0..nodes)
        .filter(|&node| left[node] && feeds[node] == 0)
        .collect::<Vec<_>>();
    while let Some(node) = feeding_nothing.pop() {
        left[node] = false;
        for &supplier in &suppliers[node] {
            if left[supplier] {
                feeds[supplier] -= 1;
                if feeds[supplier] == 0 {
                    feeding_nothing.push(supplier);
                }
            }
        }
    }
    left.iter()
        .position(|&on_cycle| on_cycle)
        .expect("a graph with no order has a cycle")
}
