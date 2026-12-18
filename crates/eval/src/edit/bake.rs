//! Bakes data bindings into keyframes and caption words into cues.

use super::{BakeTarget, EditError, EditReport};
use crate::SampleContext;
use crate::time_curve::Motion;
use alpha2_model::{
    Animated, AnimatedPoint, DataAnchor, DataBinding, DataInterpolation, DataSpace, DataValues,
    DataVia, Domain, Interpolation, Keyframe, PointKeyframe, Project, Vec2,
};
use alpha2_time::{MediaTime, TimeRange};

/// A value found at a bake target's path, with the domain its keyframe values must lie in.
enum Slot<'a> {
    Scalar(&'a mut Animated<f32>, Domain),
    /// A two-component value, each component in the domain.
    Vec2(&'a mut Animated<Vec2>, Domain),
    Point(&'a mut AnimatedPoint),
    /// A built-in effect's parameter, with its declared type and range; `None` for a host effect.
    Param(
        &'a mut Animated<alpha2_model::EffectValue>,
        Option<(alpha2_model::EffectParamType, Domain)>,
    ),
    /// A mask's path, which may follow one point per vertex.
    Path(&'a mut alpha2_model::PathGeometry),
}

pub(super) fn bake(
    project: &Project,
    targets: &[BakeTarget],
) -> Result<(Project, EditReport), EditError> {
    let mut edited = project.clone();
    for target in targets {
        match target {
            BakeTarget::Track { track, property } if property == "captions" => {
                let position = edited
                    .timeline
                    .tracks
                    .iter()
                    .position(|candidate| &candidate.id == track)
                    .ok_or_else(|| EditError::UnknownTarget(format!("track {track}")))?;
                let captions = edited.timeline.tracks[position]
                    .captions
                    .as_ref()
                    .filter(|captions| captions.from_words.is_some())
                    .ok_or_else(|| EditError::NothingToBake(format!("track {track} captions")))?;
                let cues = crate::caption_cues(project, track, captions)
                    .map_err(|_| words_past_their_limits(track))?;
                let captions = edited.timeline.tracks[position]
                    .captions
                    .as_mut()
                    .expect("captions");
                captions.cues = cues;
                captions.from_words = None;
            }
            BakeTarget::Track { track, property } => {
                let position = edited
                    .timeline
                    .tracks
                    .iter()
                    .position(|candidate| &candidate.id == track)
                    .ok_or_else(|| EditError::UnknownTarget(format!("track {track}")))?;
                let at = format!("track {track} {property}");
                let extent = project.extent().unwrap_or_else(|| {
                    TimeRange::new(MediaTime::ZERO, MediaTime::ZERO).expect("range")
                });
                let audio = &mut edited.timeline.tracks[position].audio;
                let slot = match property.as_str() {
                    "audio.gain" => Slot::Scalar(&mut audio.gain, Domain::GAIN),
                    "audio.pan" => Slot::Scalar(&mut audio.pan, Domain::PAN),
                    _ => return Err(EditError::UnknownTarget(at)),
                };
                bake_value(project, slot, None, &at, extent, None)?;
            }
            BakeTarget::Clip { clip, property } => {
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
                let window = found.timeline_range;
                let (property, channel) = channel_of(property);
                let slot = clip_slot(found, property)
                    .ok_or_else(|| EditError::UnknownTarget(at.clone()))?;
                bake_value(project, slot, channel, &at, window, None)?;
            }
            BakeTarget::Node {
                composition,
                node,
                property,
            } => {
                let at = format!("composition {composition} node {node} {property}");
                let found = edited
                    .compositions
                    .iter_mut()
                    .find(|candidate| &candidate.id == composition)
                    .ok_or_else(|| {
                        EditError::UnknownTarget(format!("composition {composition}"))
                    })?;
                let original = project
                    .compositions
                    .iter()
                    .find(|candidate| &candidate.id == composition)
                    .expect("the same composition");
                let entry = found
                    .nodes
                    .iter_mut()
                    .find(|candidate| &candidate.id == node)
                    .ok_or_else(|| EditError::UnknownTarget(format!("node {node}")))?;
                let (property, channel) = channel_of(property);
                let slot = node_slot(&mut entry.op, property)
                    .ok_or_else(|| EditError::UnknownTarget(at.clone()))?;
                bake_value(
                    project,
                    slot,
                    channel,
                    &at,
                    TimeRange::new(MediaTime::ZERO, MediaTime::ZERO).expect("range"),
                    Some(original),
                )?;
            }
        }
    }
    Ok((edited, EditReport::default()))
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
    slot: Slot<'_>,
    channel: Option<usize>,
    at: &str,
    window: TimeRange,
    composition: Option<&alpha2_model::Composition>,
) -> Result<(), EditError> {
    let (channels, domain) = match slot.into_channels() {
        Ok(split) => split,
        Err(slot) if channel.is_none() => {
            return bake_slot(project, slot, at, window, composition);
        }
        Err(_) => return Err(EditError::UnknownTarget(at.to_owned())),
    };
    let domain = domain.ok_or_else(|| EditError::UnboundedParameter(at.to_owned()))?;
    let mut baked = false;
    for (index, value) in channels.iter_mut().enumerate() {
        if channel.is_some_and(|wanted| wanted != index) || value.data().is_none() {
            continue;
        }
        bake_slot(
            project,
            Slot::Scalar(value, domain),
            at,
            window,
            composition,
        )?;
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

impl<'a> Slot<'a> {
    fn into_channels(self) -> Result<(&'a mut [Animated<f32>], Option<Domain>), Self> {
        match self {
            Self::Vec2(Animated::Split { channels }, domain) => Ok((channels, Some(domain))),
            Self::Point(AnimatedPoint::Split { channels }) => Ok((channels, Some(Domain::ANY))),
            Self::Param(Animated::Split { channels }, declared) => {
                Ok((channels, declared.map(|(_, domain)| domain)))
            }
            other => Err(other),
        }
    }
}

fn clip_slot<'a>(clip: &'a mut alpha2_model::Clip, property: &str) -> Option<Slot<'a>> {
    Some(match property {
        "visual.position" => Slot::Point(&mut clip.visual.position),
        "visual.scale" => Slot::Vec2(&mut clip.visual.scale, Domain::ANY),
        "visual.rotation_degrees" => Slot::Scalar(&mut clip.visual.rotation_degrees, Domain::ANY),
        "visual.opacity" => Slot::Scalar(&mut clip.visual.opacity, Domain::UNIT),
        "audio.gain" => Slot::Scalar(&mut clip.audio.gain, Domain::GAIN),
        "audio.pan" => Slot::Scalar(&mut clip.audio.pan, Domain::PAN),
        _ => mask_slot(&mut clip.masks, property)?,
    })
}

fn mask_slot<'a>(masks: &'a mut [alpha2_model::ShapeMask], property: &str) -> Option<Slot<'a>> {
    let rest = property.strip_prefix("masks[")?;
    let (index, field) = rest.split_once("].")?;
    let mask = masks.get_mut(index.parse::<usize>().ok()?)?;
    if field == "feather" {
        return Some(Slot::Scalar(&mut mask.feather, Domain::NON_NEGATIVE));
    }
    geometry_slot(&mut mask.shape, field.strip_prefix("shape.")?)
}

fn geometry_slot<'a>(shape: &'a mut alpha2_model::ShapeGeometry, field: &str) -> Option<Slot<'a>> {
    use alpha2_model::ShapeGeometry;
    Some(match (shape, field) {
        (ShapeGeometry::Rectangle(geometry), "center") => Slot::Point(&mut geometry.center),
        (ShapeGeometry::Rectangle(geometry), "size") => {
            Slot::Vec2(&mut geometry.size, Domain::NON_NEGATIVE)
        }
        (ShapeGeometry::Rectangle(geometry), "corner_radius") => {
            Slot::Scalar(&mut geometry.corner_radius, Domain::NON_NEGATIVE)
        }
        (ShapeGeometry::Rectangle(geometry), "rotation_degrees") => {
            Slot::Scalar(&mut geometry.rotation_degrees, Domain::ANY)
        }
        (ShapeGeometry::Ellipse(geometry), "center") => Slot::Point(&mut geometry.center),
        (ShapeGeometry::Ellipse(geometry), "size") => {
            Slot::Vec2(&mut geometry.size, Domain::NON_NEGATIVE)
        }
        (ShapeGeometry::Ellipse(geometry), "rotation_degrees") => {
            Slot::Scalar(&mut geometry.rotation_degrees, Domain::ANY)
        }
        (ShapeGeometry::Polystar(geometry), "center") => Slot::Point(&mut geometry.center),
        (ShapeGeometry::Polystar(geometry), "points") => {
            Slot::Scalar(&mut geometry.points, Domain::POLYSTAR_POINTS)
        }
        (ShapeGeometry::Polystar(geometry), "outer_radius") => {
            Slot::Scalar(&mut geometry.outer_radius, Domain::NON_NEGATIVE)
        }
        (ShapeGeometry::Polystar(geometry), "inner_radius") => {
            Slot::Scalar(&mut geometry.inner_radius, Domain::NON_NEGATIVE)
        }
        (ShapeGeometry::Polystar(geometry), "outer_roundness") => {
            Slot::Scalar(&mut geometry.outer_roundness, Domain::UNIT)
        }
        (ShapeGeometry::Polystar(geometry), "inner_roundness") => {
            Slot::Scalar(&mut geometry.inner_roundness, Domain::UNIT)
        }
        (ShapeGeometry::Polystar(geometry), "rotation_degrees") => {
            Slot::Scalar(&mut geometry.rotation_degrees, Domain::ANY)
        }
        (ShapeGeometry::Path(geometry), "path") => Slot::Path(geometry),
        _ => return None,
    })
}

fn node_slot<'a>(op: &'a mut alpha2_model::NodeOp, property: &str) -> Option<Slot<'a>> {
    use alpha2_model::NodeOp;
    Some(match op {
        NodeOp::Effect { effect, .. } | NodeOp::Transition { effect, .. }
            if property.starts_with("effect.params.") =>
        {
            let name = property.strip_prefix("effect.params.")?;
            let declared = alpha2_model::builtin_effect(&effect.id)
                .and_then(|spec| spec.param(name))
                .map(|param| (param.param_type, param.domain()));
            Slot::Param(effect.params.get_mut(name)?, declared)
        }
        NodeOp::Transition { progress, .. } if property == "progress" => {
            Slot::Scalar(progress, Domain::UNIT)
        }
        NodeOp::Transform { transform, .. } => match property {
            "transform.position" => Slot::Point(&mut transform.position),
            "transform.scale" => Slot::Vec2(&mut transform.scale, Domain::ANY),
            "transform.rotation_degrees" => {
                Slot::Scalar(&mut transform.rotation_degrees, Domain::ANY)
            }
            "transform.opacity" => Slot::Scalar(&mut transform.opacity, Domain::UNIT),
            _ => return None,
        },
        NodeOp::KeyMix { opacity, .. } if property == "opacity" => {
            Slot::Scalar(opacity, Domain::UNIT)
        }
        NodeOp::ShapeMask { masks, .. } => mask_slot(masks, property)?,
        NodeOp::Merge { layers } => {
            let index = property
                .strip_prefix("layers[")?
                .strip_suffix("].opacity")?;
            Slot::Scalar(
                &mut layers.get_mut(index.parse::<usize>().ok()?)?.opacity,
                Domain::UNIT,
            )
        }
        _ => return None,
    })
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
/// (timeline places) or at each sample (composition places), plus every frame start for canvas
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
    composition: Option<&alpha2_model::Composition>,
    linear: bool,
    at: &str,
) -> Result<Vec<i64>, EditError> {
    let Some(set) = project.data.iter().find(|set| set.id == binding.data) else {
        return Ok(Vec::new());
    };
    let Some(samples) = set.values.samples() else {
        return Ok(Vec::new());
    };
    if let Some(composition) = composition {
        match composition_reader(project, composition, binding) {
            Ok(Reader::Mapped(map)) => {
                let window = mapped_window(project, composition, map);
                return mapped_key_times(project, map, &samples.times, window, linear, at);
            }
            Ok(Reader::Shown(clip)) => {
                let through = DataBinding {
                    via: Some(DataVia::Clip(clip.id.clone())),
                    ..binding.clone()
                };
                let index = crate::DataIndex::new(project);
                let timeline = SampleContext::timeline(project, &index);
                let reference = clip.composition.as_ref().expect("a clip showing it");
                let start = clip.timeline_range.start();
                let mut times: Vec<i64> = key_times(
                    project,
                    &through,
                    &timeline,
                    clip.timeline_range,
                    None,
                    linear,
                    at,
                )?
                .into_iter()
                .filter_map(|time| Some(reference.local_time(start, MediaTime(time))?.ticks()))
                .collect();
                times.sort_unstable();
                times.dedup();
                return Ok(times);
            }
            Ok(Reader::Started | Reader::Other) | Err(()) => {}
        }
        let start = composition
            .nodes
            .iter()
            .find_map(|node| match (&node.op, &binding.via) {
                (
                    alpha2_model::NodeOp::Media { start, .. },
                    Some(alpha2_model::DataVia::Node(via)),
                ) if &node.id == via => Some(start.ticks()),
                _ => None,
            });
        let Some(start) = start else {
            return Ok(Vec::new());
        };
        let mut times = Vec::new();
        for time in &samples.times {
            let time = time.ticks() - start;
            if time >= 0 {
                times.push(time);
                if times.len() > alpha2_model::MAX_KEYFRAMES {
                    return Err(too_many_keyframes(at));
                }
            }
        }
        return Ok(times);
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
    Started,
    /// A media node with a time map.
    Mapped(&'a alpha2_model::NodeTimeMap),
    /// The clip node, with the one timeline clip showing the composition.
    Shown(&'a alpha2_model::Clip),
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
        alpha2_model::NodeOp::Media { .. } => Ok(Reader::Started),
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
                (Some(clip), None, false) => Ok(Reader::Shown(clip)),
                _ => Err(()),
            }
        }
        _ => Ok(Reader::Other),
    }
}

fn showing<'a>(
    project: &Project,
    clip: &'a alpha2_model::Clip,
) -> Option<(crate::composition::ShowingClip<'a>, MediaTime)> {
    let reference = clip.composition.as_ref()?;
    let start = clip.timeline_range.start();
    Some((
        crate::composition::ShowingClip {
            timeline_range: clip.timeline_range,
            source_range: clip.source_range,
            time_map: &clip.time_map,
            rate: project.settings.frame_rate,
            scale: reference.scale,
            timeline_time: start,
        },
        reference.local_time(start, start)?,
    ))
}

fn mapped_window(
    project: &Project,
    composition: &alpha2_model::Composition,
    map: &alpha2_model::NodeTimeMap,
) -> (i64, i64) {
    let keyed = map.keyframes.last().map_or(0, |key| key.time.ticks());
    let shown = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .filter_map(|clip| {
            let reference = clip.composition.as_ref()?;
            (reference.id == composition.id).then_some(())?;
            let last = MediaTime(clip.timeline_range.end().ticks() - 1);
            Some(
                reference
                    .local_time(clip.timeline_range.start(), last)?
                    .ticks(),
            )
        })
        .max()
        .unwrap_or(0);
    (0, keyed.max(shown).saturating_add(1))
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
    composition: Option<&alpha2_model::Composition>,
) -> Result<(), EditError> {
    let binding = binding_of(&slot).ok_or_else(|| EditError::NothingToBake(at.to_owned()))?;
    let index = crate::DataIndex::new(project);
    let context = match composition {
        Some(composition) => {
            let context = SampleContext::composition(project, &index, composition);
            match composition_reader(project, composition, &binding)
                .map_err(|()| EditError::NoSingleReader(at.to_owned()))?
            {
                Reader::Shown(clip) => context.shown_by(showing(project, clip)),
                Reader::Mapped(_) | Reader::Started | Reader::Other => context,
            }
        }
        None => SampleContext::timeline(project, &index),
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
    let mut times = key_times(project, &binding, &context, window, composition, linear, at)?;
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
    let scalar = |at: i64| crate::bound_scalar(&binding, MediaTime(at), &context).unwrap_or(0.0);
    let pair = |at: i64| crate::bound_vec2(&binding, MediaTime(at), &context).unwrap_or_default();
    match slot {
        Slot::Scalar(value, domain) => {
            if linear {
                times = with_crossings(&times, domain, |at| vec![scalar(at)]);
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
                times = with_crossings(&times, domain, |at| {
                    let value = pair(at);
                    vec![value.x, value.y]
                });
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
                times = with_crossings(&times, domain, sample);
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
                                &context,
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

/// `times` plus, between two neighbours where a component of the line `sample` draws crosses an
/// end of `domain`, the ticks either side of the crossing. Linear keys clamped at those ticks
/// then show the live value, which is clamped after interpolating, at every tick.
fn with_crossings(times: &[i64], domain: Domain, sample: impl Fn(i64) -> Vec<f32>) -> Vec<i64> {
    let mut out = times.to_vec();
    for pair in times.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        for (start, end) in sample(from).into_iter().zip(sample(to)) {
            for bound in [domain.min, domain.max] {
                let (start, end, bound) = (f64::from(start), f64::from(end), f64::from(bound));
                if !bound.is_finite() || (start - bound) * (end - bound) >= 0.0 {
                    continue;
                }
                #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                let crossing = from as f64 + (bound - start) / (end - start) * (to - from) as f64;
                #[allow(clippy::cast_possible_truncation)]
                let below = crossing.floor() as i64;
                out.extend(
                    [below, below + 1]
                        .into_iter()
                        .filter(|tick| from < *tick && *tick < to),
                );
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The refusal of a caption bake whose words derive no cues to count.
fn words_past_their_limits(track: &alpha2_model::TrackId) -> EditError {
    EditError::TooManyCues {
        track: track.clone(),
        found: None,
        maximum: alpha2_model::MAX_CLIPS_PER_TRACK,
    }
}
