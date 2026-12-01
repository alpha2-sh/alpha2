//! The graph that track and bus outputs and sends form, as validation, the effect budget and a
//! mixer all read it.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use crate::{AudioNodeRef, AudioSend, BusId, ModelError, Project};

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
}

/// Which of its source's signals an edge carries.
#[derive(Copy, Clone, Debug, Eq, Hash, PartialEq)]
pub enum AudioEdgeKind {
    /// The source's output, after its fader and pan.
    Output,
    /// The send at this position of the source's `sends`.
    Send(usize),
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
/// that feed it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AudioRouting {
    /// Every track and bus, sources first: tracks in timeline order, then buses, each bus after
    /// the buses that feed it, ties in document order.
    pub order: Vec<AudioNode>,
    /// Every edge, grouped by what it feeds (buses in document order, then the master) and, in
    /// one group, in the order the sums add them: from tracks in timeline order, then from buses
    /// in document order; for one source, its output before its sends in their order.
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

/// Which edges carry signal and which nodes are heard, under mute and solo (see
/// [`AudioRouting::liveness`]).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AudioLiveness {
    /// Whether each edge carries signal, parallel to [`AudioRouting::edges`].
    pub edges: Vec<bool>,
    /// Whether each track reaches the master over live edges, by timeline position.
    pub tracks: Vec<bool>,
    /// The same for each bus, by position in `audio.buses`.
    pub buses: Vec<bool>,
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
    /// Aligns every path to the output, given the delay of each effect chain: `chain_latency` of
    /// a track or bus, or of the master for `None`.
    ///
    /// A consumer reads an edge ahead of the output by its own lead plus its chain's latency (the
    /// master by its chain's latency alone). A node's lead is the largest such need among its
    /// edges, so its longest path is read directly and each shorter one waits for the
    /// difference.
    #[must_use]
    pub fn alignment(&self, chain_latency: impl Fn(Option<AudioNode>) -> u64) -> AudioAlignment {
        let tracks = self
            .order
            .iter()
            .filter(|node| matches!(node, AudioNode::Track(_)))
            .count();
        let mut alignment = AudioAlignment {
            track_leads: vec![0; tracks],
            bus_leads: vec![0; self.order.len() - tracks],
            edge_needs: vec![0; self.edges.len()],
        };
        let mut edges_from: HashMap<AudioNode, Vec<usize>> = HashMap::new();
        for (index, edge) in self.edges.iter().enumerate() {
            edges_from.entry(edge.from).or_default().push(index);
        }
        let master = chain_latency(None);
        for &node in self.order.iter().rev() {
            let mut lead = 0;
            for &index in edges_from.get(&node).map_or(&[][..], Vec::as_slice) {
                let need = match self.edges[index].to {
                    AudioSink::Master => master,
                    AudioSink::Bus(bus) => alignment.bus_leads[bus]
                        .saturating_add(chain_latency(Some(AudioNode::Bus(bus)))),
                };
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
}

impl AudioRouting {
    /// Which edges of `project`, whose routing this is, carry signal.
    ///
    /// A muted track or bus feeds nothing. With nothing soloed every other edge is live.
    /// Otherwise an edge is live when its source is soloed or fed by a soloed node, or its
    /// consumer is soloed or feeds one; the master is neither, so it hears a node only through
    /// the first rule. An edge into a bus that reaches the master over no live edge is not live
    /// either.
    #[must_use]
    pub fn liveness(&self, project: &Project) -> AudioLiveness {
        let tracks = project.timeline.tracks.len();
        let index_of = |node: AudioNode| match node {
            AudioNode::Track(track) => track,
            AudioNode::Bus(bus) => tracks + bus,
        };
        let flags = |pick: fn(&crate::TrackAudio) -> bool, of_bus: fn(&crate::AudioBus) -> bool| {
            project
                .timeline
                .tracks
                .iter()
                .map(|track| pick(&track.audio))
                .chain(project.audio.buses.iter().map(of_bus))
                .collect::<Vec<_>>()
        };
        let muted = flags(|track| track.muted, |bus| bus.muted);
        let soloed = flags(|track| track.solo, |bus| bus.solo);
        let any_solo = soloed.contains(&true);
        let mut edges_from = vec![Vec::new(); muted.len()];
        for (index, edge) in self.edges.iter().enumerate() {
            edges_from[index_of(edge.from)].push(index);
        }
        let consumer = |edge: usize| match self.edges[edge].to {
            AudioSink::Master => None,
            AudioSink::Bus(bus) => Some(tracks + bus),
        };

        let mut fed_by_solo = soloed.clone();
        for &node in &self.order {
            let node = index_of(node);
            if fed_by_solo[node] {
                for consumer in edges_from[node].iter().filter_map(|&edge| consumer(edge)) {
                    fed_by_solo[consumer] = true;
                }
            }
        }
        let mut feeds_solo = soloed;
        let mut heard = vec![false; muted.len()];
        let mut live = vec![false; self.edges.len()];
        for &node in self.order.iter().rev() {
            let node = index_of(node);
            for &edge in &edges_from[node] {
                let consumer = consumer(edge);
                if consumer.is_some_and(|consumer| feeds_solo[consumer]) {
                    feeds_solo[node] = true;
                }
            }
            for &edge in &edges_from[node] {
                let consumer = consumer(edge);
                let in_solo = !any_solo
                    || fed_by_solo[node]
                    || consumer.is_some_and(|consumer| feeds_solo[consumer]);
                live[edge] =
                    !muted[node] && in_solo && consumer.is_none_or(|consumer| heard[consumer]);
                heard[node] |= live[edge];
            }
        }
        let buses = heard.split_off(tracks);
        AudioLiveness {
            edges: live,
            tracks: heard,
            buses,
        }
    }
}

impl Project {
    /// Resolves every output and send into the routing graph.
    ///
    /// # Errors
    /// Returns [`ModelError::DuplicateAudioBus`] for a bus id used twice,
    /// [`ModelError::UnknownAudioBus`] for an output or send that names no bus, and
    /// [`ModelError::AudioRoutingCycle`] when a bus feeds itself, directly or through others.
    pub fn audio_routing(&self) -> Result<AudioRouting, ModelError> {
        let tracks = &self.timeline.tracks;
        let buses = &self.audio.buses;
        let mut positions = HashMap::with_capacity(buses.len());
        for (position, bus) in buses.iter().enumerate() {
            if positions.insert(&bus.id, position).is_some() {
                return Err(ModelError::DuplicateAudioBus {
                    bus: bus.id.clone(),
                });
            }
        }

        let mut edges = Vec::with_capacity(tracks.len() + buses.len());
        let mut connect = |from: AudioNode, output: Option<&BusId>, sends: &[AudioSend]| {
            let sink = |bus: &BusId| {
                positions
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
        edges.sort_by_key(|edge| {
            let consumer = match edge.to {
                AudioSink::Bus(bus) => bus,
                AudioSink::Master => usize::MAX,
            };
            let source = match edge.from {
                AudioNode::Track(track) => (0, track),
                AudioNode::Bus(bus) => (1, bus),
            };
            let signal = match edge.kind {
                AudioEdgeKind::Output => 0,
                AudioEdgeKind::Send(send) => 1 + send,
            };
            (consumer, source, signal)
        });

        let order = self.audio_node_order(&edges)?;
        Ok(AudioRouting { order, edges })
    }

    fn audio_node_order(&self, edges: &[AudioEdge]) -> Result<Vec<AudioNode>, ModelError> {
        let tracks = self.timeline.tracks.len();
        let nodes = tracks + self.audio.buses.len();
        let index_of = |node: AudioNode| match node {
            AudioNode::Track(track) => track,
            AudioNode::Bus(bus) => tracks + bus,
        };
        let node_at = |index: usize| {
            if index < tracks {
                AudioNode::Track(index)
            } else {
                AudioNode::Bus(index - tracks)
            }
        };
        let consumer = |edge: &AudioEdge| match edge.to {
            AudioSink::Master => None,
            AudioSink::Bus(bus) => Some(tracks + bus),
        };

        let mut waiting = vec![0_usize; nodes];
        let mut consumers: Vec<Vec<usize>> = vec![Vec::new(); nodes];
        for edge in edges {
            if let Some(consumer) = consumer(edge) {
                waiting[consumer] += 1;
                consumers[index_of(edge.from)].push(consumer);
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
