//! Bakes data bindings into keyframes and caption words into cues.

use super::bake_context::{BakeContext, no_time};
use super::bake_slot::{BusValues, Slot, clip_slot, effect_slot, node_slot};
use super::read_window::OneClip;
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

pub(super) fn bake(
    project: &Project,
    targets: &[BakeTarget],
) -> Result<(Project, EditReport), EditError> {
    let edited = bake_each(&BakeContext::new(project), targets)?;
    Ok((edited, EditReport::default()))
}

pub(super) fn bake_and_read(
    project: &Project,
    targets: &[BakeTarget],
) -> Result<(Project, Vec<serde_json::Result<String>>), EditError> {
    let context = &BakeContext::new(project);
    let mut edited = bake_each(context, targets)?;
    let values = targets
        .iter()
        .map(|target| {
            if let Some(track) = caption_track(target) {
                let captions = track_of(&mut edited, track)?.captions.as_ref();
                return Ok(serde_json::to_string(
                    captions.map_or(&[][..], |captions| &captions.cues),
                ));
            }
            let Found {
                slot, channel, at, ..
            } = find(context, &mut edited, target)?;
            slot.and_then(|slot| slot.json(channel))
                .ok_or(EditError::UnknownTarget(at))
        })
        .collect::<Result<_, _>>()?;
    Ok((edited, values))
}

fn bake_each<'a>(
    context: &BakeContext<'a>,
    targets: &'a [BakeTarget],
) -> Result<Project, EditError> {
    let project = context.project;
    let mut edited = project.clone();
    for target in targets {
        if let Some(track) = caption_track(target) {
            bake_captions(project, &mut edited, track)?;
        } else {
            bake_value(context, find(context, &mut edited, target)?)?;
        }
    }
    Ok(edited)
}

fn caption_track(target: &BakeTarget) -> Option<&TrackId> {
    match target {
        BakeTarget::Track { track, property } if property == "captions" => Some(track),
        _ => None,
    }
}

struct Found<'a, 'e> {
    slot: Option<Slot<'e>>,
    channel: Option<usize>,
    at: String,
    window: TimeRange,
    place: Option<Place<'a>>,
}

fn find<'a, 'e>(
    context: &BakeContext<'a>,
    edited: &'e mut Project,
    target: &'a BakeTarget,
) -> Result<Found<'a, 'e>, EditError> {
    let of_bus = |bus: BusValues<'e>, field: Option<&str>, at: String| Found {
        slot: field.and_then(|field| bus.slot(field)),
        channel: None,
        at,
        window: context.extent,
        place: None,
    };
    match target {
        BakeTarget::Track { track, property } => {
            let audio = &mut track_of(edited, track)?.audio;
            let bus = BusValues {
                gain: &mut audio.gain,
                pan: Some(&mut audio.pan),
                sends: &mut audio.sends,
                effects: &mut audio.effects,
            };
            let field = property.strip_prefix("audio.");
            Ok(of_bus(bus, field, format!("track {track} {property}")))
        }
        BakeTarget::Master { property, .. } => {
            let bus = BusValues {
                gain: &mut edited.audio.gain,
                pan: None,
                sends: &mut [],
                effects: &mut edited.audio.effects,
            };
            let field = property.strip_prefix("audio.");
            Ok(of_bus(bus, field, format!("the master bus {property}")))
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
            Ok(of_bus(
                values,
                Some(property),
                format!("bus {bus} {property}"),
            ))
        }
        BakeTarget::Clip { clip, property } => find_in_clip(context, edited, clip, property),
        BakeTarget::Transition {
            transition,
            property,
        } => find_in_transition(context, edited, transition, property),
        BakeTarget::Node {
            composition,
            node,
            property,
        } => find_in_node(context, edited, composition, node, property),
    }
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

fn find_in_clip<'a, 'e>(
    context: &BakeContext<'a>,
    edited: &'e mut Project,
    clip: &ClipId,
    property: &str,
) -> Result<Found<'a, 'e>, EditError> {
    let at = format!("clip {clip} {property}");
    let (track, position) = context
        .clip(clip)
        .ok_or_else(|| EditError::UnknownTarget(format!("clip {clip}")))?;
    let found = &mut edited.timeline.tracks[track].clips[position];
    if property == "visual.correction" {
        return Err(EditError::CorrectionNotBakeable(at));
    }
    let window = if property.starts_with("visual.") {
        shutter_window(context.project, found)
    } else {
        found.timeline_range
    };
    let (property, channel) = channel_of(property);
    Ok(Found {
        slot: clip_slot(found, property),
        channel,
        at,
        window,
        place: None,
    })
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

fn find_in_transition<'a, 'e>(
    context: &BakeContext<'a>,
    edited: &'e mut Project,
    transition: &TransitionRef,
    property: &str,
) -> Result<Found<'a, 'e>, EditError> {
    let TransitionRef { track, from, to } = transition;
    let of = format!("transition {from} to {to} of track {track}");
    let Some((track, position)) = context.transition(track, from, to) else {
        track_of(edited, track)?;
        return Err(EditError::UnknownTarget(of));
    };
    let found = &mut edited.timeline.tracks[track].transitions[position];
    let window = found.timeline_range;
    let (field, channel) = channel_of(property);
    Ok(Found {
        slot: effect_slot(&mut found.effect, field),
        channel,
        at: format!("{of} {property}"),
        window,
        place: None,
    })
}

fn find_in_node<'a, 'e>(
    context: &BakeContext<'a>,
    edited: &'e mut Project,
    composition: &CompositionId,
    node: &NodeId,
    property: &'a str,
) -> Result<Found<'a, 'e>, EditError> {
    let at = format!("composition {composition} node {node} {property}");
    let of = context
        .composition(composition)
        .ok_or_else(|| EditError::UnknownTarget(format!("composition {composition}")))?;
    let (outer, position) = context
        .node_position(composition, node)
        .ok_or_else(|| EditError::UnknownTarget(format!("node {node}")))?;
    let entry = &mut edited.compositions[outer].nodes[position];
    let (field, channel) = channel_of(property);
    Ok(Found {
        slot: node_slot(context, &mut entry.op, field),
        channel,
        at,
        window: no_time(),
        place: Some(Place {
            composition: of,
            node: &of.nodes[position],
            control: field.strip_prefix("controls."),
        }),
    })
}

fn channel_of(property: &str) -> (&str, Option<usize>) {
    property
        .strip_suffix(']')
        .and_then(|rest| rest.rsplit_once(".channels["))
        .and_then(|(base, index)| Some((base, Some(index.parse().ok()?))))
        .unwrap_or((property, None))
}

fn bake_value<'a>(context: &BakeContext<'a>, found: Found<'a, '_>) -> Result<(), EditError> {
    let Found {
        slot,
        channel,
        at,
        window,
        place,
    } = found;
    let at = at.as_str();
    let slot = slot.ok_or_else(|| EditError::UnknownTarget(at.to_owned()))?;
    let (channels, domain) = match slot.into_channels() {
        Ok(split) => split,
        Err(slot) if channel.is_none() => {
            return bake_slot(context, slot, at, window, place);
        }
        Err(_) => return Err(EditError::UnknownTarget(at.to_owned())),
    };
    let domain = domain.ok_or_else(|| EditError::UnboundedParameter(at.to_owned()))?;
    let mut baked = false;
    for (index, value) in channels.iter_mut().enumerate() {
        if channel.is_some_and(|wanted| wanted != index) || value.data().is_none() {
            continue;
        }
        bake_slot(context, Slot::Scalar(value, domain), at, window, place)?;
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

fn key_times<'a>(
    context: &BakeContext<'a>,
    binding: &DataBinding,
    read: &SampleContext<'_>,
    window: TimeRange,
    place: Option<Place<'a>>,
    linear: bool,
    at: &str,
) -> Result<Vec<i64>, EditError> {
    let project = context.project;
    let Some((set, _)) = context.data.set(project, &binding.data) else {
        return Ok(Vec::new());
    };
    let Some(samples) = set.values.samples() else {
        return Ok(Vec::new());
    };
    if let Some(place) = place {
        return composition_key_times(context, binding, place, &samples.times, linear, at);
    }
    let (start, end) = (window.start().ticks(), window.end().ticks());
    let mut times = vec![start];
    let mut cursor = start;
    while let Some(next) = crate::next_data_change(binding, MediaTime(cursor), read) {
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
        let breaks = line_breaks(context, set, binding, window, &times, at)?;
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

fn composition_key_times<'a>(
    context: &BakeContext<'a>,
    binding: &DataBinding,
    place: Place<'a>,
    samples: &[MediaTime],
    linear: bool,
    at: &str,
) -> Result<Vec<i64>, EditError> {
    let window = context
        .uses
        .borrow_mut()
        .read_window(place.composition, place.node, place.control)
        .map_err(|_| too_many_keyframes(at))?;
    match composition_reader(context, place.composition, binding) {
        Ok(Reader::Mapped(map)) => {
            let keyed = map.keyframes.last().map_or(0, |key| key.time.ticks());
            let (first, last) = window.unwrap_or((0, 0));
            let window = (first.min(0), last.max(keyed).saturating_add(1));
            mapped_key_times(context.project, map, samples, window, linear, at)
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
            let timeline = SampleContext::timeline(context.project, &context.data);
            let range = clip.clip().timeline_range;
            let keys = key_times(context, &through, &timeline, range, None, linear, at)?;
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
    context: &'a BakeContext<'_>,
    composition: &'a alpha2_model::Composition,
    binding: &DataBinding,
) -> Result<Reader<'a>, ()> {
    let Some(DataVia::Node(via)) = &binding.via else {
        return Ok(Reader::Other);
    };
    let Some(node) = context.node(&composition.id, via) else {
        return Ok(Reader::Other);
    };
    match &node.op {
        alpha2_model::NodeOp::Media {
            time_map: Some(map),
            ..
        } => Ok(Reader::Mapped(map)),
        alpha2_model::NodeOp::Media { start, .. } => Ok(Reader::Started(*start)),
        alpha2_model::NodeOp::Clip {} => {
            let rate = context.project.settings.frame_rate;
            context
                .only_clip_showing(&composition.id)
                .and_then(|clip| OneClip::new(clip, context.data.joins(), rate))
                .map(Reader::Shown)
                .ok_or(())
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
    context: &BakeContext<'_>,
    set: &alpha2_model::DataSet,
    binding: &DataBinding,
    window: TimeRange,
    changes: &[i64],
    at: &str,
) -> Result<Vec<i64>, EditError> {
    let (DataAnchor::Source { .. }, Some(DataVia::Clip(via))) = (&set.anchor, &binding.via) else {
        return Ok(Vec::new());
    };
    let project = context.project;
    let Some(clip) = context.data.clip(project, via) else {
        return Ok(Vec::new());
    };
    let (start, end) = (window.start().ticks(), window.end().ticks());
    let rate = project.settings.frame_rate;
    let mut breaks = crate::ClipTimes::placed(context.data.joins().placement(clip), rate)
        .and_then(|times| times.line_breaks((start, end), alpha2_model::MAX_KEYFRAMES))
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

struct Line {
    anchor: Option<MediaTime>,
    moves: bool,
    holds: bool,
}

fn line_at(bindings: &[DataBinding], time: MediaTime, context: &SampleContext<'_>) -> Line {
    let mut line = Line {
        anchor: None,
        moves: false,
        holds: false,
    };
    for binding in bindings {
        let read = crate::data::read_at(binding, time, context);
        let moves = read.as_ref().is_none_or(|read| read.between_known_samples);
        line.anchor = line.anchor.or(read.map(|read| read.anchor));
        line.moves |= moves;
        line.holds |= !moves;
    }
    line
}

fn with_ends_of_lines(
    times: &[i64],
    at: &str,
    line: impl Fn(i64) -> Line,
) -> Result<Vec<i64>, EditError> {
    let mut out: Vec<i64> = times.first().copied().into_iter().collect();
    for pair in times.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let (this, next) = (line(from), line(to));
        let jumps = this.holds || (next.holds && next.anchor < this.anchor);
        if this.moves && jumps && from < to - 1 {
            out.push(to - 1);
        }
        out.push(to);
        if out.len() > alpha2_model::MAX_KEYFRAMES {
            return Err(too_many_keyframes(at));
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_lines)]
fn bake_slot<'a>(
    shared: &BakeContext<'a>,
    slot: Slot<'_>,
    at: &str,
    window: TimeRange,
    place: Option<Place<'a>>,
) -> Result<(), EditError> {
    let binding = binding_of(&slot).ok_or_else(|| EditError::NothingToBake(at.to_owned()))?;
    let project = shared.project;
    let (context, shown_by) = match place {
        Some(Place { composition, .. }) => {
            let reader = composition_reader(shared, composition, &binding)
                .map_err(|()| EditError::NoSingleReader(at.to_owned()))?;
            let shown_by = match reader {
                Reader::Shown(clip) => Some(clip),
                Reader::Mapped(_) | Reader::Started(_) | Reader::Other => None,
            };
            let context = SampleContext::composition(project, &shared.data, composition);
            (context, shown_by)
        }
        None => (SampleContext::timeline(project, &shared.data), None),
    };
    let context_at = |at: i64| {
        shown_by.map_or(context, |clip: OneClip<'_>| {
            context.shown_by(clip.showing(at))
        })
    };
    let values = shared
        .data
        .set(project, &binding.data)
        .map(|(set, _)| &set.values);
    let linear = values
        .and_then(DataValues::samples)
        .is_some_and(|samples| samples.interpolation == DataInterpolation::Linear)
        && binding.space != Some(DataSpace::Canvas);
    let bindings = match &slot {
        Slot::Path(geometry) => geometry.data.as_ref().map_or_else(Vec::new, |path| {
            path.channels
                .iter()
                .map(|channel| path.vertex(channel))
                .collect()
        }),
        _ => vec![binding.clone()],
    };
    let line = |at: i64| line_at(&bindings, MediaTime(at), &context_at(at));
    let interpolation = |at: i64| {
        if linear && line(at).moves {
            Interpolation::Linear
        } else {
            Interpolation::Hold
        }
    };
    let mut times = key_times(shared, &binding, &context, window, place, linear, at)?;
    if times.is_empty() {
        times.push(window.start().ticks());
    }
    if linear {
        times = with_ends_of_lines(&times, at, line)?;
    }
    let points = matches!(values, Some(DataValues::Points(_)));
    let scalar =
        |at: i64| crate::bound_scalar(&binding, MediaTime(at), &context_at(at)).unwrap_or(0.0);
    let pair =
        |at: i64| crate::bound_vec2(&binding, MediaTime(at), &context_at(at)).unwrap_or_default();
    match slot {
        Slot::Scalar(value, domain) => {
            if linear {
                times = with_crossings(
                    &times,
                    domain,
                    at,
                    |at| line(at).moves,
                    |at| vec![scalar(at)],
                )?;
            }
            *value = Animated::keyed(
                times
                    .iter()
                    .map(|time| Keyframe {
                        time: MediaTime(*time),
                        value: domain.clamp(scalar(*time)),
                        interpolation: interpolation(*time),
                    })
                    .collect(),
            );
        }
        Slot::Vec2(value, domain) => {
            if linear {
                times = with_crossings(
                    &times,
                    domain,
                    at,
                    |at| line(at).moves,
                    |at| {
                        let value = pair(at);
                        vec![value.x, value.y]
                    },
                )?;
            }
            *value = Animated::keyed(
                times
                    .iter()
                    .map(|time| {
                        let value = pair(*time);
                        Keyframe {
                            time: MediaTime(*time),
                            value: Vec2::new(domain.clamp(value.x), domain.clamp(value.y)),
                            interpolation: interpolation(*time),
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
                        interpolation: interpolation(*time),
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
                times = with_crossings(&times, domain, at, |at| line(at).moves, sample)?;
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
                            interpolation: interpolation(*time),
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
                        interpolation: interpolation(*time),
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
    moves: impl Fn(i64) -> bool,
    sample: impl Fn(i64) -> Vec<f32>,
) -> Result<Vec<i64>, EditError> {
    let mut out: Vec<i64> = times.first().copied().into_iter().collect();
    for pair in times.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        if !moves(from) {
            out.push(to);
            continue;
        }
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
        maximum: alpha2_model::MAX_CAPTION_FILE_CUES,
    }
}
