//! Bakes data bindings into keyframes and caption words into cues.

use super::bake_slot::{BusValues, Slot, clip_slot, effect_slot, node_slot};
use super::read_window::{OneClip, read_window};
use super::{BakeTarget, EditError, EditReport, TransitionRef};
use crate::SampleContext;
use crate::time_curve::Motion;
use alpha2_model::{
    Animated, AnimatedPoint, Clip, ClipId, CompositionId, DataAnchor, DataBinding,
    DataInterpolation, DataSpace, DataValues, DataVia, Domain, Interpolation, Keyframe, NodeId,
    PointKeyframe, Project, Track, TrackId, Vec2,
};
use alpha2_time::{MediaTime, TimeRange};

#[derive(Clone, Copy)]
struct Place<'a> {
    composition: &'a alpha2_model::Composition,
    node: &'a alpha2_model::CompositionNode,
    control: Option<&'a str>,
}

impl<'a> Place<'a> {
    fn of(
        project: &'a Project,
        composition: &alpha2_model::CompositionId,
        node: &alpha2_model::NodeId,
        property: &'a str,
    ) -> Option<Self> {
        let composition = project
            .compositions
            .iter()
            .find(|candidate| &candidate.id == composition)?;
        let node = composition
            .nodes
            .iter()
            .find(|candidate| &candidate.id == node)?;
        Some(Self {
            composition,
            node,
            control: property.strip_prefix("controls."),
        })
    }
}

pub(super) fn bake(
    project: &Project,
    targets: &[BakeTarget],
) -> Result<(Project, EditReport), EditError> {
    let mut edited = project.clone();
    for target in targets {
        match target {
            BakeTarget::Track { track, property } if property == "captions" => {
                bake_captions(project, &mut edited, track)?;
            }
            BakeTarget::Track { track, property } => {
                let audio = &mut track_of(&mut edited, track)?.audio;
                let bus = BusValues {
                    gain: &mut audio.gain,
                    pan: Some(&mut audio.pan),
                    sends: &mut audio.sends,
                    effects: &mut audio.effects,
                };
                let field = property.strip_prefix("audio.");
                bake_bus(project, bus, field, &format!("track {track} {property}"))?;
            }
            BakeTarget::Master { property, .. } => {
                let bus = BusValues {
                    gain: &mut edited.audio.gain,
                    pan: None,
                    sends: &mut [],
                    effects: &mut edited.audio.effects,
                };
                let field = property.strip_prefix("audio.");
                bake_bus(project, bus, field, &format!("the master bus {property}"))?;
            }
            BakeTarget::Bus { bus, property } => {
                let found = edited
                    .audio
                    .buses
                    .iter_mut()
                    .find(|candidate| &candidate.id == bus)
                    .ok_or_else(|| EditError::UnknownTarget(format!("bus {bus}")))?;
                let values = BusValues {
                    gain: &mut found.gain,
                    pan: Some(&mut found.pan),
                    sends: &mut found.sends,
                    effects: &mut found.effects,
                };
                let at = format!("bus {bus} {property}");
                bake_bus(project, values, Some(property), &at)?;
            }
            BakeTarget::Clip { clip, property } => {
                bake_clip(project, &mut edited, clip, property)?;
            }
            BakeTarget::Transition {
                transition,
                property,
            } => bake_transition(project, &mut edited, transition, property)?,
            BakeTarget::Node {
                composition,
                node,
                property,
            } => bake_node(project, &mut edited, composition, node, property)?,
        }
    }
    Ok((edited, EditReport::default()))
}

fn track_of<'a>(edited: &'a mut Project, track: &TrackId) -> Result<&'a mut Track, EditError> {
    edited
        .timeline
        .tracks
        .iter_mut()
        .find(|candidate| &candidate.id == track)
        .ok_or_else(|| EditError::UnknownTarget(format!("track {track}")))
}

fn bake_captions(
    project: &Project,
    edited: &mut Project,
    track: &TrackId,
) -> Result<(), EditError> {
    let captions = track_of(edited, track)?
        .captions
        .as_mut()
        .filter(|captions| captions.from_words.is_some())
        .ok_or_else(|| EditError::NothingToBake(format!("track {track} captions")))?;
    captions.cues = crate::caption_cues(project, track, captions)
        .map_err(|_| words_past_their_limits(track))?;
    captions.from_words = None;
    Ok(())
}

fn bake_bus(
    project: &Project,
    bus: BusValues<'_>,
    field: Option<&str>,
    at: &str,
) -> Result<(), EditError> {
    let window = project.extent().unwrap_or_else(no_time);
    let slot = field.and_then(|field| bus.slot(field));
    bake_value(project, slot, None, at, window, None)
}

fn no_time() -> TimeRange {
    TimeRange::new(MediaTime::ZERO, MediaTime::ZERO).expect("range")
}

fn bake_clip(
    project: &Project,
    edited: &mut Project,
    clip: &ClipId,
    property: &str,
) -> Result<(), EditError> {
    let at = format!("clip {clip} {property}");
    let found = edited
        .timeline
        .tracks
        .iter_mut()
        .flat_map(|track| track.clips.iter_mut())
        .find(|candidate| &candidate.id == clip)
        .ok_or_else(|| EditError::UnknownTarget(format!("clip {clip}")))?;
    if property == "visual.correction" {
        return Err(EditError::CorrectionNotBakeable(at));
    }
    let window = if property.starts_with("visual.") {
        shutter_window(project, found)
    } else {
        found.timeline_range
    };
    let (property, channel) = channel_of(property);
    let slot = clip_slot(found, property);
    bake_value(project, slot, channel, &at, window, None)
}

fn shutter_window(project: &Project, clip: &Clip) -> TimeRange {
    let range = clip.timeline_range;
    let (before, after) = project.settings.shutter_reach(clip.motion_blur);
    TimeRange::new(
        MediaTime(range.start().ticks().saturating_add(before)),
        MediaTime(range.end().ticks().saturating_add(after)),
    )
    .unwrap_or(range)
}

fn bake_transition(
    project: &Project,
    edited: &mut Project,
    transition: &TransitionRef,
    property: &str,
) -> Result<(), EditError> {
    let TransitionRef { track, from, to } = transition;
    let of = format!("transition {from} to {to} of track {track}");
    let found = track_of(edited, track)?
        .transitions
        .iter_mut()
        .find(|candidate| &candidate.from_clip == from && &candidate.to_clip == to)
        .ok_or_else(|| EditError::UnknownTarget(of.clone()))?;
    let window = found.timeline_range;
    let (field, channel) = channel_of(property);
    let slot = effect_slot(&mut found.effect, field);
    let at = format!("{of} {property}");
    bake_value(project, slot, channel, &at, window, None)
}

fn bake_node(
    project: &Project,
    edited: &mut Project,
    composition: &CompositionId,
    node: &NodeId,
    property: &str,
) -> Result<(), EditError> {
    let at = format!("composition {composition} node {node} {property}");
    let entry = edited
        .compositions
        .iter_mut()
        .find(|candidate| &candidate.id == composition)
        .ok_or_else(|| EditError::UnknownTarget(format!("composition {composition}")))?
        .nodes
        .iter_mut()
        .find(|candidate| &candidate.id == node)
        .ok_or_else(|| EditError::UnknownTarget(format!("node {node}")))?;
    let (field, channel) = channel_of(property);
    let slot = node_slot(project, &mut entry.op, field);
    let place = Place::of(project, composition, node, field);
    bake_value(project, slot, channel, &at, no_time(), place)
}

fn channel_of(property: &str) -> (&str, Option<usize>) {
    property
        .strip_suffix(']')
        .and_then(|rest| rest.rsplit_once(".channels["))
        .and_then(|(base, index)| Some((base, Some(index.parse().ok()?))))
        .unwrap_or((property, None))
}

fn bake_value(
    project: &Project,
    slot: Option<Slot<'_>>,
    channel: Option<usize>,
    at: &str,
    window: TimeRange,
    place: Option<Place<'_>>,
) -> Result<(), EditError> {
    let slot = slot.ok_or_else(|| EditError::UnknownTarget(at.to_owned()))?;
    let (channels, domain) = match slot.into_channels() {
        Ok(split) => split,
        Err(slot) if channel.is_none() => {
            return bake_slot(project, slot, at, window, place);
        }
        Err(_) => return Err(EditError::UnknownTarget(at.to_owned())),
    };
    let domain = domain.ok_or_else(|| EditError::UnboundedParameter(at.to_owned()))?;
    let mut baked = false;
    for (index, value) in channels.iter_mut().enumerate() {
        if channel.is_some_and(|wanted| wanted != index) || value.data().is_none() {
            continue;
        }
        bake_slot(project, Slot::Scalar(value, domain), at, window, place)?;
        baked = true;
    }
    if baked {
        Ok(())
    } else if channel.is_some_and(|wanted| wanted >= channels.len()) {
        Err(EditError::UnknownTarget(at.to_owned()))
    } else {
        Err(EditError::NothingToBake(at.to_owned()))
    }
}

/// The binding of a slot, if it follows data; a path's first vertex stands for its reader and
/// times, which all its vertices share.
fn binding_of(slot: &Slot<'_>) -> Option<DataBinding> {
    match slot {
        Slot::Scalar(value, _) => value.data().cloned(),
        Slot::Vec2(value, _) => value.data().cloned(),
        Slot::Point(value) => value.data().cloned(),
        Slot::Param(value, _) => value.data().cloned(),
        Slot::Path(geometry) => geometry
            .data
            .as_ref()
            .and_then(|path| Some(path.vertex(path.channels.first()?))),
    }
}

/// The times a baked binding gets keyframes at: where its value can change inside `window`
/// (timeline places) or while its composition is shown, plus every frame start for canvas
/// space, which also follows the other clip's motion. A `linear` binding also keys the first
/// change after the window, so its last line keeps its slope, where the clip it reads through
/// stops showing source time along one line, past which no change is read, and under a time
/// curve the tick before each keyframe, turn and jump and every frame start inside a segment
/// that bends.
fn key_times(
    project: &Project,
    binding: &DataBinding,
    context: &SampleContext<'_>,
    window: TimeRange,
    place: Option<Place<'_>>,
    linear: bool,
    at: &str,
) -> Result<Vec<i64>, EditError> {
    let Some(set) = project.data.iter().find(|set| set.id == binding.data) else {
        return Ok(Vec::new());
    };
    let Some(samples) = set.values.samples() else {
        return Ok(Vec::new());
    };
    if let Some(place) = place {
        return composition_key_times(project, binding, place, &samples.times, linear, at);
    }
    let (start, end) = (window.start().ticks(), window.end().ticks());
    let mut times = vec![start];
    let mut cursor = start;
    while let Some(next) = crate::next_data_change(binding, MediaTime(cursor), context) {
        if next.ticks() >= end {
            if linear {
                times.push(next.ticks());
            }
            break;
        }
        times.push(next.ticks());
        if times.len() > alpha2_model::MAX_KEYFRAMES {
            return Err(too_many_keyframes(at));
        }
        cursor = next.ticks();
    }
    if linear {
        let breaks = line_breaks(project, set, binding, window, &times, at)?;
        times.extend(breaks);
    }
    if binding.space == Some(DataSpace::Canvas) {
        times.extend(frames_after_start(project.settings.frame_rate, window, at)?);
    }
    times.sort_unstable();
    times.dedup();
    if times.len() > alpha2_model::MAX_KEYFRAMES {
        return Err(too_many_keyframes(at));
    }
    Ok(times)
}

fn composition_key_times(
    project: &Project,
    binding: &DataBinding,
    place: Place<'_>,
    samples: &[MediaTime],
    linear: bool,
    at: &str,
) -> Result<Vec<i64>, EditError> {
    let window = read_window(project, place.composition, place.node, place.control)
        .map_err(|_| too_many_keyframes(at))?;
    match composition_reader(project, place.composition, binding) {
        Ok(Reader::Mapped(map)) => {
            let keyed = map.keyframes.last().map_or(0, |key| key.time.ticks());
            let (first, last) = window.unwrap_or((0, 0));
            let window = (first.min(0), last.max(keyed).saturating_add(1));
            mapped_key_times(project, map, samples, window, linear, at)
        }
        Ok(Reader::Started(start)) => {
            let first = window.map_or(0, |(first, _)| first.min(0));
            let mut times = vec![first];
            if linear && first < 0 {
                times.push(0);
            }
            times.extend(
                samples
                    .iter()
                    .map(|sample| sample.ticks() - start.ticks())
                    .filter(|time| *time > 0)
                    .take(alpha2_model::MAX_KEYFRAMES + 1),
            );
            if times.len() > alpha2_model::MAX_KEYFRAMES {
                return Err(too_many_keyframes(at));
            }
            Ok(times)
        }
        Ok(Reader::Shown(clip)) => {
            let through = DataBinding {
                via: Some(DataVia::Clip(clip.clip().id.clone())),
                ..binding.clone()
            };
            let index = crate::DataIndex::new(project);
            let timeline = SampleContext::timeline(project, &index);
            let range = clip.clip().timeline_range;
            let keys = key_times(project, &through, &timeline, range, None, linear, at)?;
            let times = clip.key_times(&keys, window, linear);
            if times.len() > alpha2_model::MAX_KEYFRAMES {
                return Err(too_many_keyframes(at));
            }
            Ok(times)
        }
        Ok(Reader::Other) | Err(()) => Ok(Vec::new()),
    }
}

fn frames_after_start(
    rate: alpha2_time::FrameRate,
    window: TimeRange,
    at: &str,
) -> Result<Vec<i64>, EditError> {
    let (start, end) = (window.start().ticks(), window.end().ticks());
    let first = rate.frame_at_or_before(window.start()).unwrap_or(0);
    let last = rate.frame_at_or_before(window.end()).unwrap_or(first);
    if usize::try_from(last.saturating_sub(first))
        .map_or(true, |frames| frames > alpha2_model::MAX_KEYFRAMES)
    {
        return Err(too_many_keyframes(at));
    }
    let mut frames = Vec::new();
    let mut frame = first;
    while let Some(time) = rate.frame_start(frame) {
        if time.ticks() >= end {
            break;
        }
        if time.ticks() > start {
            frames.push(time.ticks());
        }
        frame += 1;
    }
    Ok(frames)
}

enum Reader<'a> {
    /// A media node with a `start`.
    Started(MediaTime),
    /// A media node with a time map.
    Mapped(&'a alpha2_model::NodeTimeMap),
    /// The clip node, with the one timeline clip showing the composition.
    Shown(OneClip<'a>),
    /// No reader, or no node of the composition.
    Other,
}

fn composition_reader<'a>(
    project: &'a Project,
    composition: &'a alpha2_model::Composition,
    binding: &DataBinding,
) -> Result<Reader<'a>, ()> {
    let Some(DataVia::Node(via)) = &binding.via else {
        return Ok(Reader::Other);
    };
    let Some(node) = composition.nodes.iter().find(|node| &node.id == via) else {
        return Ok(Reader::Other);
    };
    match &node.op {
        alpha2_model::NodeOp::Media {
            time_map: Some(map),
            ..
        } => Ok(Reader::Mapped(map)),
        alpha2_model::NodeOp::Media { start, .. } => Ok(Reader::Started(*start)),
        alpha2_model::NodeOp::Clip {} => {
            let mut showing = project
                .timeline
                .tracks
                .iter()
                .flat_map(|track| &track.clips)
                .filter(|clip| {
                    clip.composition
                        .as_ref()
                        .is_some_and(|shown| shown.id == composition.id)
                });
            let nested = project.compositions.iter().any(|other| {
                other.nodes.iter().any(|node| {
                    matches!(&node.op, alpha2_model::NodeOp::Group { composition: inner, .. }
                        if inner == &composition.id)
                })
            }) || project
                .sources
                .iter()
                .any(|source| source.composition.as_ref() == Some(&composition.id));
            match (showing.next(), showing.next(), nested) {
                (Some(clip), None, false) => OneClip::new(clip, project.settings.frame_rate)
                    .map(Reader::Shown)
                    .ok_or(()),
                _ => Err(()),
            }
        }
        _ => Ok(Reader::Other),
    }
}

fn too_many_keyframes(at: &str) -> EditError {
    EditError::TooManyKeyframes {
        of: at.to_owned(),
        maximum: alpha2_model::MAX_KEYFRAMES,
    }
}

fn mapped_key_times(
    project: &Project,
    map: &alpha2_model::NodeTimeMap,
    samples: &[MediaTime],
    (start, end): (i64, i64),
    linear: bool,
    at: &str,
) -> Result<Vec<i64>, EditError> {
    let curve = crate::TimeCurve {
        keys: &map.keyframes,
        before: map.before,
        after: map.after,
    };
    let shown = |tick: i64| {
        crate::MediaClock::Map(map)
            .source_time(MediaTime(tick))
            .ticks()
    };
    let index_at = |tick: i64| samples.partition_point(|sample| sample.ticks() <= shown(tick));
    let Some(cuts) = curve.cuts(start, end, crate::retime::MAX_STRETCHES) else {
        return Err(too_many_keyframes(at));
    };
    let mut times = Vec::new();
    for (position, &run_start) in cuts.iter().enumerate() {
        let run_end = cuts.get(position + 1).copied().unwrap_or(end).min(end);
        times.push(run_start);
        if times.len() > alpha2_model::MAX_KEYFRAMES {
            return Err(too_many_keyframes(at));
        }
        let mut cursor = run_start;
        while cursor < run_end {
            let current = index_at(cursor);
            let next =
                crate::retime::first_reached(cursor + 1, run_end, |tick| index_at(tick) != current);
            if next >= run_end {
                break;
            }
            times.push(next);
            if times.len() > alpha2_model::MAX_KEYFRAMES {
                return Err(too_many_keyframes(at));
            }
            cursor = next;
        }
    }
    if linear {
        let rate = project.settings.frame_rate;
        let mut bent = Vec::new();
        for (position, &run_start) in cuts.iter().enumerate() {
            let run_end = cuts.get(position + 1).copied().unwrap_or(end).min(end);
            let is_bent = curve.motion_at(run_start) == Motion::Bend
                || (run_start + 1 < run_end && curve.motion_at(run_start + 1) == Motion::Bend);
            if !is_bent {
                continue;
            }
            let mut frame = rate.frame_at_or_before(MediaTime(run_start)).unwrap_or(0);
            while let Some(time) = rate
                .frame_start(frame)
                .filter(|time| time.ticks() < run_end)
            {
                if time.ticks() >= run_start && curve.motion_at(time.ticks()) == Motion::Bend {
                    bent.push(time.ticks());
                    if bent.len() > alpha2_model::MAX_KEYFRAMES {
                        return Err(too_many_keyframes(at));
                    }
                }
                frame += 1;
            }
        }
        times.extend(bent);
        let held_at_zero = |tick: i64| curve.shown(tick).is_none_or(|source| source < 0);
        for (position, &run_start) in cuts.iter().enumerate() {
            let run_end = cuts.get(position + 1).copied().unwrap_or(end).min(end);
            let held = held_at_zero(run_start);
            let turn =
                crate::retime::first_reached(run_start, run_end, |tick| held_at_zero(tick) != held);
            if turn < run_end {
                times.extend([turn - 1, turn]);
            }
        }
        let jumps: Vec<i64> = times
            .iter()
            .map(|change| change - 1)
            .filter(|before| curve.motion_at(*before) == Motion::Stairs)
            .collect();
        times.extend(jumps);
        times.extend(cuts.iter().map(|cut| cut - 1));
        times.push(end - 1);
    }
    times.retain(|tick| (start..end).contains(tick));
    times.sort_unstable();
    times.dedup();
    if times.len() > alpha2_model::MAX_KEYFRAMES {
        return Err(too_many_keyframes(at));
    }
    Ok(times)
}

fn line_breaks(
    project: &Project,
    set: &alpha2_model::DataSet,
    binding: &DataBinding,
    window: TimeRange,
    changes: &[i64],
    at: &str,
) -> Result<Vec<i64>, EditError> {
    let (DataAnchor::Source { .. }, Some(DataVia::Clip(via))) = (&set.anchor, &binding.via) else {
        return Ok(Vec::new());
    };
    let Some(clip) = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .find(|clip| &clip.id == via)
    else {
        return Ok(Vec::new());
    };
    let (start, end) = (window.start().ticks(), window.end().ticks());
    let rate = project.settings.frame_rate;
    let mut breaks = crate::picture_line_breaks(
        clip.timeline_range,
        clip.source_range,
        &clip.time_map,
        rate,
        (start, end),
        alpha2_model::MAX_KEYFRAMES,
    )
    .ok_or_else(|| too_many_keyframes(at))?;
    if let Some(curve) = crate::TimeCurve::of(&clip.time_map) {
        let bends = curve
            .bend_spans(start, end, alpha2_model::MAX_KEYFRAMES)
            .ok_or_else(|| too_many_keyframes(at))?;
        for (from, to) in bends {
            let mut frame = rate.frame_at_or_before(MediaTime(from)).unwrap_or(0);
            while let Some(time) = rate.frame_start(frame) {
                if time.ticks() >= to {
                    break;
                }
                if time.ticks() >= from {
                    breaks.push(time.ticks());
                    if breaks.len() > alpha2_model::MAX_KEYFRAMES {
                        return Err(too_many_keyframes(at));
                    }
                }
                frame += 1;
            }
        }
        let jumps = changes
            .iter()
            .map(|change| change - 1)
            .filter(|before| curve.motion_at(*before) == Motion::Stairs);
        let cuts = curve
            .cuts(start, end, alpha2_model::MAX_KEYFRAMES)
            .ok_or_else(|| too_many_keyframes(at))?;
        breaks.extend(jumps.chain(cuts.iter().map(|cut| cut - 1)));
    }
    breaks.push(end - 1);
    breaks.retain(|tick| (start..end).contains(tick));
    Ok(breaks)
}

#[allow(clippy::too_many_lines)]
fn bake_slot(
    project: &Project,
    slot: Slot<'_>,
    at: &str,
    window: TimeRange,
    place: Option<Place<'_>>,
) -> Result<(), EditError> {
    let binding = binding_of(&slot).ok_or_else(|| EditError::NothingToBake(at.to_owned()))?;
    let index = crate::DataIndex::new(project);
    let (context, shown_by) = match place {
        Some(Place { composition, .. }) => {
            let reader = composition_reader(project, composition, &binding)
                .map_err(|()| EditError::NoSingleReader(at.to_owned()))?;
            let shown_by = match reader {
                Reader::Shown(clip) => Some(clip),
                Reader::Mapped(_) | Reader::Started(_) | Reader::Other => None,
            };
            let context = SampleContext::composition(project, &index, composition);
            (context, shown_by)
        }
        None => (SampleContext::timeline(project, &index), None),
    };
    let context_at = |at: i64| {
        shown_by.map_or(context, |clip: OneClip<'_>| {
            context.shown_by(clip.showing(at))
        })
    };
    let linear = project
        .data
        .iter()
        .find(|set| set.id == binding.data)
        .and_then(|set| set.values.samples())
        .is_some_and(|samples| samples.interpolation == DataInterpolation::Linear)
        && binding.space != Some(DataSpace::Canvas);
    let interpolation = if linear {
        Interpolation::Linear
    } else {
        Interpolation::Hold
    };
    let mut times = key_times(project, &binding, &context, window, place, linear, at)?;
    if times.is_empty() {
        times.push(window.start().ticks());
    }
    let points = matches!(
        project
            .data
            .iter()
            .find(|set| set.id == binding.data)
            .map(|set| &set.values),
        Some(DataValues::Points(_))
    );
    let scalar =
        |at: i64| crate::bound_scalar(&binding, MediaTime(at), &context_at(at)).unwrap_or(0.0);
    let pair =
        |at: i64| crate::bound_vec2(&binding, MediaTime(at), &context_at(at)).unwrap_or_default();
    match slot {
        Slot::Scalar(value, domain) => {
            if linear {
                times = with_crossings(&times, domain, at, |at| vec![scalar(at)])?;
            }
            *value = Animated::keyed(
                times
                    .iter()
                    .map(|time| Keyframe {
                        time: MediaTime(*time),
                        value: domain.clamp(scalar(*time)),
                        interpolation: interpolation.clone(),
                    })
                    .collect(),
            );
        }
        Slot::Vec2(value, domain) => {
            if linear {
                times = with_crossings(&times, domain, at, |at| {
                    let value = pair(at);
                    vec![value.x, value.y]
                })?;
            }
            *value = Animated::keyed(
                times
                    .iter()
                    .map(|time| {
                        let value = pair(*time);
                        Keyframe {
                            time: MediaTime(*time),
                            value: Vec2::new(domain.clamp(value.x), domain.clamp(value.y)),
                            interpolation: interpolation.clone(),
                        }
                    })
                    .collect(),
            );
        }
        Slot::Point(value) => {
            *value = AnimatedPoint::keyed(
                times
                    .iter()
                    .map(|time| PointKeyframe {
                        time: MediaTime(*time),
                        value: pair(*time),
                        interpolation: interpolation.clone(),
                        out_tangent: Vec2::default(),
                        in_tangent: Vec2::default(),
                    })
                    .collect(),
            );
        }
        Slot::Param(value, declared) => {
            let (declared, domain) =
                declared.ok_or_else(|| EditError::UnboundedParameter(at.to_owned()))?;
            let vector = points || declared == alpha2_model::EffectParamType::Vec2;
            let sample = |at: i64| {
                if vector {
                    let value = pair(at);
                    vec![value.x, value.y]
                } else {
                    vec![scalar(at)]
                }
            };
            if linear {
                times = with_crossings(&times, domain, at, sample)?;
            }
            *value = Animated::keyed(
                times
                    .iter()
                    .map(|time| {
                        let values = sample(*time);
                        let value = if vector {
                            alpha2_model::EffectValue::Vec2([
                                domain.clamp(values[0]),
                                domain.clamp(values[1]),
                            ])
                        } else {
                            alpha2_model::EffectValue::Float(domain.clamp(values[0]))
                        };
                        Keyframe {
                            time: MediaTime(*time),
                            value,
                            interpolation: interpolation.clone(),
                        }
                    })
                    .collect(),
            );
        }
        Slot::Path(geometry) => {
            let path = geometry.data.take().expect("a bound path");
            let shape = |at: i64| alpha2_model::Path {
                subpaths: vec![alpha2_model::Subpath {
                    closed: path.closed,
                    vertices: path
                        .channels
                        .iter()
                        .map(|channel| alpha2_model::PathVertex {
                            point: crate::bound_vec2(
                                &path.vertex(channel),
                                MediaTime(at),
                                &context_at(at),
                            )
                            .unwrap_or_default(),
                            in_tangent: Vec2::default(),
                            out_tangent: Vec2::default(),
                        })
                        .collect(),
                }],
            };
            geometry.path = Animated::keyed(
                times
                    .iter()
                    .map(|time| Keyframe {
                        time: MediaTime(*time),
                        value: shape(*time),
                        interpolation: interpolation.clone(),
                    })
                    .collect(),
            );
        }
    }
    Ok(())
}

fn with_crossings(
    times: &[i64],
    domain: Domain,
    at: &str,
    sample: impl Fn(i64) -> Vec<f32>,
) -> Result<Vec<i64>, EditError> {
    let mut out: Vec<i64> = times.first().copied().into_iter().collect();
    for pair in times.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let mut crossings = Vec::new();
        for (component, (start, end)) in sample(from).into_iter().zip(sample(to)).enumerate() {
            for bound in [domain.min, domain.max] {
                let past = |value: f32| f64::from(value) - f64::from(bound);
                let opposite = |value: f32| past(start) * past(value) < 0.0;
                if !opposite(end) {
                    continue;
                }
                let crossing = crate::retime::first_reached(from + 1, to, |tick| {
                    opposite(sample(tick)[component])
                });
                crossings.extend(
                    [crossing - 1, crossing]
                        .into_iter()
                        .filter(|tick| from < *tick && *tick < to),
                );
            }
        }
        crossings.sort_unstable();
        crossings.dedup();
        out.extend(crossings);
        out.push(to);
        if out.len() > alpha2_model::MAX_KEYFRAMES {
            return Err(too_many_keyframes(at));
        }
    }
    Ok(out)
}

/// The refusal of a caption bake whose words derive no cues to count.
fn words_past_their_limits(track: &alpha2_model::TrackId) -> EditError {
    EditError::TooManyCues {
        track: track.clone(),
        found: None,
        maximum: alpha2_model::MAX_CLIPS_PER_TRACK,
    }
}
