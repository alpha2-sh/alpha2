//! The composition times at which a project draws a composition.

use crate::MediaClock;
use crate::retime::{ClipTimes, MAX_STRETCHES};
use alpha2_media::SourceId;
use alpha2_model::{
    Clip, ClipComposition, Composition, CompositionId, CompositionNode, NodeId, NodeOp, Project,
};
use alpha2_time::{FrameRate, MediaTime};
use std::collections::{HashMap, HashSet};

type Ticks = (i64, i64);

#[derive(Debug)]
pub(super) struct TooManyPieces;

enum Use<'a> {
    Applied(&'a Clip),
    Played(&'a Clip),
    Grouped(&'a Composition, &'a NodeId),
    Read(&'a Composition, &'a NodeId, MediaClock<'a>),
}

pub(super) struct Uses<'a> {
    project: &'a Project,
    compositions: HashMap<&'a CompositionId, &'a Composition>,
    of: HashMap<&'a CompositionId, Vec<Use<'a>>>,
    shown: HashMap<&'a CompositionId, Option<Ticks>>,
    offsets: HashMap<&'a CompositionId, HashMap<&'a NodeId, Ticks>>,
}

impl<'a> Uses<'a> {
    pub(super) fn new(project: &'a Project) -> Self {
        let drawn_by: HashMap<&SourceId, &CompositionId> = project
            .sources
            .iter()
            .filter_map(|source| Some((&source.id, source.composition.as_ref()?)))
            .collect();
        let mut of: HashMap<&CompositionId, Vec<Use<'a>>> = HashMap::new();
        for clip in project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
        {
            if let Some(applied) = &clip.composition {
                of.entry(&applied.id).or_default().push(Use::Applied(clip));
            }
            if let Some(drawn) = drawn_by.get(&clip.source_id) {
                of.entry(drawn).or_default().push(Use::Played(clip));
            }
        }
        for outer in &project.compositions {
            for node in outer.nodes.iter().filter(|node| !node.bypass) {
                match &node.op {
                    NodeOp::Group { composition, .. } => of
                        .entry(composition)
                        .or_default()
                        .push(Use::Grouped(outer, &node.id)),
                    NodeOp::Media {
                        source_id,
                        start,
                        time_map,
                        ..
                    } => {
                        if let Some(drawn) = drawn_by.get(source_id) {
                            let clock = time_map
                                .as_ref()
                                .map_or(MediaClock::Start(*start), MediaClock::Map);
                            of.entry(drawn)
                                .or_default()
                                .push(Use::Read(outer, &node.id, clock));
                        }
                    }
                    _ => {}
                }
            }
        }
        Self {
            project,
            compositions: project
                .compositions
                .iter()
                .map(|composition| (&composition.id, composition))
                .collect(),
            of,
            shown: HashMap::new(),
            offsets: HashMap::new(),
        }
    }

    pub(super) fn read_window(
        &mut self,
        composition: &'a Composition,
        node: &'a CompositionNode,
        control: Option<&str>,
    ) -> Result<Option<Ticks>, TooManyPieces> {
        let Some(shown) = self.shown(&composition.id)? else {
            return Ok(None);
        };
        let offsets = self.offsets(composition).get(&node.id).copied();
        let read_from = match &node.op {
            NodeOp::Transform {
                motion_blur: true, ..
            } => {
                let settings = &self.project.settings;
                Some(settings.shutter.reach(settings.frame_rate))
            }
            NodeOp::Group {
                composition: group, ..
            } => control.and_then(|control| self.control_offsets(group, control)),
            _ => None,
        };
        Ok(Some(moved(
            moved(shown, offsets.unwrap_or_default()),
            read_from.unwrap_or_default(),
        )))
    }

    fn control_offsets(&mut self, group: &CompositionId, control: &str) -> Option<Ticks> {
        let group = *self.compositions.get(group)?;
        let control = group
            .controls
            .iter()
            .find(|candidate| candidate.name == control)?;
        self.offsets(group).get(&control.node).copied()
    }

    fn offsets(&mut self, composition: &'a Composition) -> &HashMap<&'a NodeId, Ticks> {
        self.offsets
            .entry(&composition.id)
            .or_insert_with(|| read_offsets(composition))
    }

    fn shown(&mut self, id: &'a CompositionId) -> Result<Option<Ticks>, TooManyPieces> {
        if let Some(known) = self.shown.get(id) {
            return Ok(*known);
        }
        self.shown.insert(id, None);
        let mut shown = None;
        for place in self.of.remove(id).unwrap_or_default() {
            let at = match place {
                Use::Applied(clip) => applied(clip),
                Use::Played(clip) => self.played(clip)?,
                Use::Grouped(outer, node) => self.drawn(outer, node)?,
                Use::Read(outer, node, clock) => match self.drawn(outer, node)? {
                    Some(at) => Some(clock_window(clock, at)?),
                    None => None,
                },
            };
            shown = joined(shown, at);
        }
        self.shown.insert(id, shown);
        Ok(shown)
    }

    fn drawn(
        &mut self,
        outer: &'a Composition,
        node: &'a NodeId,
    ) -> Result<Option<Ticks>, TooManyPieces> {
        let Some(offsets) = self.offsets(outer).get(node).copied() else {
            return Ok(None);
        };
        Ok(self.shown(&outer.id)?.map(|shown| moved(shown, offsets)))
    }

    fn played(&self, clip: &Clip) -> Result<Option<Ticks>, TooManyPieces> {
        let times = ClipTimes::new(
            clip.timeline_range,
            clip.source_range,
            &clip.time_map,
            self.project.settings.frame_rate,
        )
        .ok_or(TooManyPieces)?;
        Ok(times
            .stretches()
            .iter()
            .map(|stretch| (stretch.low, stretch.high))
            .reduce(join))
    }
}

fn applied(clip: &Clip) -> Option<Ticks> {
    let reference = clip.composition.as_ref()?;
    let (start, end) = (clip.timeline_range.start(), clip.timeline_range.end());
    Some((
        reference.local_time(start, start)?.ticks(),
        reference
            .local_time(start, MediaTime(end.ticks() - 1))?
            .ticks(),
    ))
}

fn clock_window(clock: MediaClock<'_>, (first, last): Ticks) -> Result<Ticks, TooManyPieces> {
    let shown = |tick: i64| clock.source_time(MediaTime(tick)).ticks();
    let ends = (shown(first), shown(last));
    let ends = (ends.0.min(ends.1), ends.0.max(ends.1));
    let MediaClock::Map(map) = clock else {
        return Ok(ends);
    };
    let curve = crate::TimeCurve {
        keys: &map.keyframes,
        before: map.before,
        after: map.after,
    };
    let cuts = curve
        .cuts(first, last.saturating_add(1), MAX_STRETCHES)
        .ok_or(TooManyPieces)?;
    Ok(cuts
        .iter()
        .flat_map(|cut| [shown(*cut), shown((cut - 1).max(first))])
        .fold(ends, |window, at| join(window, (at, at))))
}

fn read_offsets(composition: &Composition) -> HashMap<&NodeId, Ticks> {
    let nodes: HashMap<&NodeId, &CompositionNode> = composition
        .nodes
        .iter()
        .map(|node| (&node.id, node))
        .collect();
    let Some(output) = &composition.output else {
        return HashMap::new();
    };
    let mut order = Vec::new();
    inputs_first(output, &nodes, &mut HashSet::new(), &mut order);
    let mut offsets = HashMap::from([(output, (0, 0))]);
    for node in order.into_iter().rev() {
        let at = offsets[&node.id];
        let at = match node.op {
            NodeOp::TimeOffset { offset, .. } if !node.bypass => {
                moved(at, (offset.ticks(), offset.ticks()))
            }
            _ => at,
        };
        for input in node
            .needed_inputs()
            .into_iter()
            .filter_map(alpha2_model::NodeInput::node)
        {
            offsets
                .entry(input)
                .and_modify(|known| *known = join(*known, at))
                .or_insert(at);
        }
    }
    offsets
}

fn inputs_first<'a>(
    id: &'a NodeId,
    nodes: &HashMap<&'a NodeId, &'a CompositionNode>,
    visited: &mut HashSet<&'a NodeId>,
    order: &mut Vec<&'a CompositionNode>,
) {
    let Some(node) = nodes.get(id).copied() else {
        return;
    };
    if !visited.insert(id) {
        return;
    }
    for input in node
        .needed_inputs()
        .into_iter()
        .filter_map(alpha2_model::NodeInput::node)
    {
        inputs_first(input, nodes, visited, order);
    }
    order.push(node);
}

fn moved((first, last): Ticks, by: Ticks) -> Ticks {
    (first.saturating_add(by.0), last.saturating_add(by.1))
}

fn join(one: Ticks, other: Ticks) -> Ticks {
    (one.0.min(other.0), one.1.max(other.1))
}

fn joined(one: Option<Ticks>, other: Option<Ticks>) -> Option<Ticks> {
    match (one, other) {
        (Some(one), Some(other)) => Some(join(one, other)),
        (one, other) => one.or(other),
    }
}

#[derive(Clone, Copy)]
pub(super) struct OneClip<'a> {
    clip: &'a Clip,
    joins: &'a crate::joins::Joins,
    reference: &'a ClipComposition,
    rate: FrameRate,
}

impl<'a> OneClip<'a> {
    pub(super) fn new(
        clip: &'a Clip,
        joins: &'a crate::joins::Joins,
        rate: FrameRate,
    ) -> Option<Self> {
        Some(Self {
            clip,
            joins,
            reference: clip.composition.as_ref()?,
            rate,
        })
    }

    pub(super) const fn clip(&self) -> &'a Clip {
        self.clip
    }

    fn composition_time(&self, time: i64) -> Option<i64> {
        self.reference
            .local_time(self.clip.timeline_range.start(), MediaTime(time))
            .map(MediaTime::ticks)
    }

    fn first_time_reaching(&self, at: i64) -> Option<i64> {
        let scale = self.reference.scale;
        let elapsed =
            (i128::from(at) - i128::from(self.reference.offset.ticks())) * i128::from(scale.den);
        let up = -(-elapsed).checked_div_euclid(i128::from(scale.num))?;
        i64::try_from(i128::from(self.clip.timeline_range.start().ticks()) + up).ok()
    }

    fn frame_up_to(&self, time: i64) -> Option<i64> {
        let frame = self.rate.frame_at_or_before(MediaTime(time))?;
        self.rate.frame_start(frame).map(MediaTime::ticks)
    }

    pub(super) fn showing(
        &self,
        at: i64,
    ) -> Option<(crate::composition::ShowingClip<'a>, MediaTime)> {
        let first = self.first_time_reaching(at)?;
        let last = (self.first_time_reaching(at.checked_add(1)?)? - 1).max(first);
        let time = self
            .frame_up_to(last)
            .filter(|frame| *frame >= first)
            .unwrap_or(last);
        Some((
            crate::composition::ShowingClip {
                placement: self.joins.placement(self.clip),
                joined: self.joins.get(&self.clip.id),
                rate: self.rate,
                scale: self.reference.scale,
                timeline_time: MediaTime(time),
            },
            MediaTime(at),
        ))
    }

    pub(super) fn key_times(&self, keys: &[i64], window: Option<Ticks>, linear: bool) -> Vec<i64> {
        let range = self.clip.timeline_range;
        let (Some(first), Some(last)) = (
            self.composition_time(range.start().ticks()),
            self.composition_time(range.end().ticks() - 1),
        ) else {
            return Vec::new();
        };
        let mut times: Vec<i64> = Vec::with_capacity(keys.len());
        for key in keys {
            let Some(at) = self.composition_time(*key) else {
                continue;
            };
            let shared = self.frame_up_to(key - 1).is_some_and(|frame| {
                frame >= range.start().ticks() && self.composition_time(frame) == Some(at)
            });
            let at = if shared && at < last { at + 1 } else { at };
            if linear && times.last() == Some(&at) && at > first {
                times.push(at - 1);
            }
            times.push(at);
        }
        if let Some((from, to)) = window {
            if from < first {
                times.push(from);
                times.extend(linear.then_some(first - 1));
            }
            if to > last {
                times.push(last + 1);
            }
        }
        times.sort_unstable();
        times.dedup();
        times
    }
}
