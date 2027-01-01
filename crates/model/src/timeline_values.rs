//! Every value keyed in timeline time and every reference to a clip, for operations that cut or
//! move timeline time.

use crate::{
    Animated, AnimatedPoint, AudioEffect, AudioProperties, BusId, Clip, ClipId, ClipTransition,
    DataBinding, DataVia, Domain, Extrapolation, PointKeyframe, Project, ShapeGeometry, ShapeMask,
    TimeMap, TrackId, VisualProperties,
};
use alpha2_time::{MediaTime, TimeRange};

/// What holds a timeline-keyed value or a clip reference; `track` indexes `timeline.tracks`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TimelineOwner<'a> {
    /// A clip's visual, masks, audio or matte.
    Clip {
        /// Its track.
        track: usize,
        /// Its id.
        id: &'a ClipId,
        /// Its timeline range.
        range: TimeRange,
    },
    /// A transition's clips or effect parameters.
    Transition {
        /// Its track.
        track: usize,
        /// Its position in the track's `transitions`.
        index: usize,
        /// Its timeline range.
        range: TimeRange,
    },
    /// A track's bus.
    Track {
        /// Its track.
        track: usize,
        /// Its id.
        id: &'a TrackId,
    },
    /// The master bus.
    Master,
    /// A bus.
    Bus {
        /// Its position in `audio.buses`.
        bus: usize,
        /// Its id.
        id: &'a BusId,
    },
}

/// What a reference to a clip is.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ClipReference {
    /// A clip's `matte.source`.
    Matte,
    /// A transition's `from_clip`.
    TransitionFrom,
    /// A transition's `to_clip`.
    TransitionTo,
    /// A data binding's `via: { clip }`.
    Via,
}

/// A value whose keyframes are in timeline time.
pub trait TimelineValue {
    /// Moves every keyframe by `delta` ticks.
    fn shift(&mut self, delta: i64);
    /// Keeps the keyframes that decide values inside `window` (ticks, end exclusive): those
    /// inside it and the nearest one on each side, or all of them when the window reaches past
    /// an end the value does not hold at. A position also keeps the move that gives it its
    /// direction while it waits.
    fn keep_window(&mut self, window: (i64, i64));
    /// Calls `visit` with each clip a data binding of the value reads through: the value's own
    /// binding, or those of its `split` channels.
    fn via_clips(&self, visit: &mut dyn FnMut(&ClipId));
    /// [`Self::via_clips`], to point them at other clips.
    fn via_clips_mut(&mut self, visit: &mut dyn FnMut(&mut ClipId));
}

/// The positions of the keyframes that decide values inside `window`, as `first..last`.
fn decisive<K>(keys: &[K], time: impl Fn(&K) -> MediaTime, window: (i64, i64)) -> (usize, usize) {
    let first = keys
        .partition_point(|key| time(key).ticks() <= window.0)
        .saturating_sub(1);
    let last = (keys.partition_point(|key| time(key).ticks() < window.1) + 1).min(keys.len());
    (first, last.max(first))
}

fn decisive_with_direction(keys: &[PointKeyframe], window: (i64, i64)) -> (usize, usize) {
    let (first, last) = decisive(keys, |key| key.time, window);
    let moves = |index: &usize| keys[*index].moves_to(&keys[*index + 1]);
    let at = keys
        .partition_point(|key| key.time.ticks() < window.1)
        .saturating_sub(1);
    let segments = keys.len().saturating_sub(1);
    if let Some(next) = (at..segments).find(moves) {
        (first, last.max(next + 2))
    } else if let Some(before) = (0..at).rev().find(moves) {
        (first.min(before), last)
    } else {
        (first, last)
    }
}

fn reaches_past_its_keys<K>(
    keys: &[K],
    time: impl Fn(&K) -> MediaTime,
    window: (i64, i64),
    before: Extrapolation,
    after: Extrapolation,
) -> bool {
    let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
        return false;
    };
    (!before.is_hold() && window.0 < time(first).ticks())
        || (!after.is_hold() && window.1 > time(last).ticks())
}

const fn via_of(binding: &DataBinding) -> Option<&ClipId> {
    match &binding.via {
        Some(DataVia::Clip(clip)) => Some(clip),
        _ => None,
    }
}

const fn via_of_mut(binding: &mut DataBinding) -> Option<&mut ClipId> {
    match &mut binding.via {
        Some(DataVia::Clip(clip)) => Some(clip),
        _ => None,
    }
}

impl<T> TimelineValue for Animated<T> {
    fn shift(&mut self, delta: i64) {
        match self {
            Self::Keyframes { keyframes, .. } => {
                for key in keyframes {
                    key.time = MediaTime(key.time.ticks() + delta);
                }
            }
            Self::Split { channels } => shift_channels(channels, delta),
            Self::Constant { .. } | Self::Data(_) => {}
        }
    }

    fn keep_window(&mut self, window: (i64, i64)) {
        match self {
            Self::Keyframes {
                keyframes,
                before,
                after,
            } => {
                if !reaches_past_its_keys(keyframes, |key| key.time, window, *before, *after) {
                    let (first, last) = decisive(keyframes, |key| key.time, window);
                    keyframes.truncate(last);
                    keyframes.drain(..first);
                }
            }
            Self::Split { channels } => keep_channel_windows(channels, window),
            Self::Constant { .. } | Self::Data(_) => {}
        }
    }

    fn via_clips(&self, visit: &mut dyn FnMut(&ClipId)) {
        match self {
            Self::Data(binding) => via_of(binding).into_iter().for_each(visit),
            Self::Split { channels } => via_channels(channels, visit),
            Self::Constant { .. } | Self::Keyframes { .. } => {}
        }
    }

    fn via_clips_mut(&mut self, visit: &mut dyn FnMut(&mut ClipId)) {
        match self {
            Self::Data(binding) => via_of_mut(binding).into_iter().for_each(visit),
            Self::Split { channels } => via_channels_mut(channels, visit),
            Self::Constant { .. } | Self::Keyframes { .. } => {}
        }
    }
}

impl TimelineValue for crate::PathGeometry {
    fn shift(&mut self, delta: i64) {
        self.path.shift(delta);
    }

    fn keep_window(&mut self, window: (i64, i64)) {
        self.path.keep_window(window);
    }

    fn via_clips(&self, visit: &mut dyn FnMut(&ClipId)) {
        match self.data.as_ref().and_then(|binding| binding.via.as_ref()) {
            Some(DataVia::Clip(clip)) => visit(clip),
            _ => self.path.via_clips(visit),
        }
    }

    fn via_clips_mut(&mut self, visit: &mut dyn FnMut(&mut ClipId)) {
        match self.data.as_mut().and_then(|binding| binding.via.as_mut()) {
            Some(DataVia::Clip(clip)) => visit(clip),
            _ => self.path.via_clips_mut(visit),
        }
    }
}

fn shift_channels(channels: &mut [Animated<f32>], delta: i64) {
    for channel in channels {
        channel.shift(delta);
    }
}

fn keep_channel_windows(channels: &mut [Animated<f32>], window: (i64, i64)) {
    for channel in channels {
        channel.keep_window(window);
    }
}

fn via_channels(channels: &[Animated<f32>], visit: &mut dyn FnMut(&ClipId)) {
    for channel in channels {
        channel.via_clips(visit);
    }
}

fn via_channels_mut(channels: &mut [Animated<f32>], visit: &mut dyn FnMut(&mut ClipId)) {
    for channel in channels {
        channel.via_clips_mut(visit);
    }
}

impl TimelineValue for AnimatedPoint {
    fn shift(&mut self, delta: i64) {
        match self {
            Self::Keyframes { keyframes, .. } => {
                for key in keyframes {
                    key.time = MediaTime(key.time.ticks() + delta);
                }
            }
            Self::Split { channels } => shift_channels(channels, delta),
            Self::Path(motion) => motion.distance.shift(delta),
            Self::Constant { .. } | Self::Data(_) => {}
        }
    }

    fn keep_window(&mut self, window: (i64, i64)) {
        match self {
            Self::Keyframes {
                keyframes,
                before,
                after,
            } => {
                if !reaches_past_its_keys(keyframes, |key| key.time, window, *before, *after) {
                    let (first, last) = decisive_with_direction(keyframes, window);
                    keyframes.truncate(last);
                    keyframes.drain(..first);
                }
            }
            Self::Split { channels } => keep_channel_windows(channels, window),
            Self::Path(motion) => motion.distance.keep_window(window),
            Self::Constant { .. } | Self::Data(_) => {}
        }
    }

    fn via_clips(&self, visit: &mut dyn FnMut(&ClipId)) {
        match self {
            Self::Data(binding) => via_of(binding).into_iter().for_each(visit),
            Self::Split { channels } => via_channels(channels, visit),
            Self::Path(motion) => motion.distance.via_clips(visit),
            Self::Constant { .. } | Self::Keyframes { .. } => {}
        }
    }

    fn via_clips_mut(&mut self, visit: &mut dyn FnMut(&mut ClipId)) {
        match self {
            Self::Data(binding) => via_of_mut(binding).into_iter().for_each(visit),
            Self::Split { channels } => via_channels_mut(channels, visit),
            Self::Path(motion) => motion.distance.via_clips_mut(visit),
            Self::Constant { .. } | Self::Keyframes { .. } => {}
        }
    }
}

impl TimelineValue for TimeMap {
    fn shift(&mut self, delta: i64) {
        if let Self::Curve { keyframes, .. } = self {
            for key in keyframes {
                key.time = MediaTime(key.time.ticks() + delta);
            }
        }
    }

    fn keep_window(&mut self, window: (i64, i64)) {
        if let Self::Curve {
            keyframes,
            before,
            after,
        } = self
            && !reaches_past_its_keys(keyframes, |key| key.time, window, *before, *after)
        {
            let (first, last) = decisive(keyframes, |key| key.time, window);
            let last = last.max(first + 2).min(keyframes.len());
            keyframes.truncate(last);
            keyframes.drain(..first.min(last.saturating_sub(2)));
        }
    }

    fn via_clips(&self, _: &mut dyn FnMut(&ClipId)) {}

    fn via_clips_mut(&mut self, _: &mut dyn FnMut(&mut ClipId)) {}
}

/// A visitor of timeline-clock values, given each value's place as `Type.field` (`Type[tag]`
/// for an enum variant), the names of the model's JSON schema.
pub type TimelineVisit<'v> = dyn FnMut(&'static str, &mut dyn TimelineValue) + 'v;

/// A visitor of bus values, given each value's owner, place and the values it accepts.
pub type BusVisit<'v> = dyn FnMut(TimelineOwner<'_>, &'static str, Domain, &mut Animated<f32>) + 'v;

fn clip_values(
    visual: &mut VisualProperties,
    masks: &mut [ShapeMask],
    audio: &mut AudioProperties,
    time_map: &mut TimeMap,
    visit: &mut TimelineVisit<'_>,
) {
    visit("VisualProperties.position", &mut visual.position);
    visit("VisualProperties.scale", &mut visual.scale);
    visit(
        "VisualProperties.rotation_degrees",
        &mut visual.rotation_degrees,
    );
    visit("VisualProperties.opacity", &mut visual.opacity);
    for mask in masks {
        visit("ShapeMask.feather", &mut mask.feather);
        geometry_values(&mut mask.shape, visit);
    }
    visit("AudioProperties.gain", &mut audio.gain);
    visit("AudioProperties.pan", &mut audio.pan);
    effect_values(&mut audio.effects, &mut |at, _, value| visit(at, value));
    visit("Clip.time_map", time_map);
}

fn effect_values(
    effects: &mut [AudioEffect],
    visit: &mut dyn FnMut(&'static str, Domain, &mut Animated<f32>),
) {
    for effect in effects {
        effect.for_each_param_mut(&mut |param| visit(param.place, param.domain, param.value));
    }
}

fn geometry_values(geometry: &mut ShapeGeometry, visit: &mut TimelineVisit<'_>) {
    match geometry {
        ShapeGeometry::Rectangle(shape) => {
            visit("ShapeGeometry[rectangle].center", &mut shape.center);
            visit("ShapeGeometry[rectangle].size", &mut shape.size);
            visit(
                "ShapeGeometry[rectangle].corner_radius",
                &mut shape.corner_radius,
            );
            visit(
                "ShapeGeometry[rectangle].rotation_degrees",
                &mut shape.rotation_degrees,
            );
        }
        ShapeGeometry::Ellipse(shape) => {
            visit("ShapeGeometry[ellipse].center", &mut shape.center);
            visit("ShapeGeometry[ellipse].size", &mut shape.size);
            visit(
                "ShapeGeometry[ellipse].rotation_degrees",
                &mut shape.rotation_degrees,
            );
        }
        ShapeGeometry::Polystar(shape) => {
            visit("ShapeGeometry[polystar].center", &mut shape.center);
            visit("ShapeGeometry[polystar].points", &mut shape.points);
            visit(
                "ShapeGeometry[polystar].outer_radius",
                &mut shape.outer_radius,
            );
            visit(
                "ShapeGeometry[polystar].inner_radius",
                &mut shape.inner_radius,
            );
            visit(
                "ShapeGeometry[polystar].outer_roundness",
                &mut shape.outer_roundness,
            );
            visit(
                "ShapeGeometry[polystar].inner_roundness",
                &mut shape.inner_roundness,
            );
            visit(
                "ShapeGeometry[polystar].rotation_degrees",
                &mut shape.rotation_degrees,
            );
        }
        ShapeGeometry::Path(shape) => visit("ShapeGeometry[path].path", shape),
    }
}

impl Clip {
    /// Calls `visit` with each of the clip's values keyed in timeline time.
    pub fn for_each_timeline_value_mut(&mut self, visit: &mut TimelineVisit<'_>) {
        clip_values(
            &mut self.visual,
            &mut self.masks,
            &mut self.audio,
            &mut self.time_map,
            visit,
        );
    }
}

impl ClipTransition {
    /// Calls `visit` with each of the transition's values keyed in timeline time.
    pub fn for_each_timeline_value_mut(&mut self, visit: &mut TimelineVisit<'_>) {
        for value in self.effect.params.values_mut() {
            visit("ClipEffect.params", value);
        }
    }
}

impl Project {
    /// Calls `visit` with every value keyed in timeline time and its owner: the clip values and
    /// transition parameters of each track in order, then [`Self::for_each_bus_value_mut`].
    pub fn for_each_timeline_value_mut(
        &mut self,
        visit: &mut dyn FnMut(TimelineOwner<'_>, &'static str, &mut dyn TimelineValue),
    ) {
        for (position, track) in self.timeline.tracks.iter_mut().enumerate() {
            for clip in &mut track.clips {
                let owner = TimelineOwner::Clip {
                    track: position,
                    id: &clip.id,
                    range: clip.timeline_range,
                };
                clip_values(
                    &mut clip.visual,
                    &mut clip.masks,
                    &mut clip.audio,
                    &mut clip.time_map,
                    &mut |at, value| visit(owner, at, value),
                );
            }
            for (index, transition) in track.transitions.iter_mut().enumerate() {
                let owner = TimelineOwner::Transition {
                    track: position,
                    index,
                    range: transition.timeline_range,
                };
                transition.for_each_timeline_value_mut(&mut |at, value| visit(owner, at, value));
            }
        }
        self.for_each_bus_value_mut(&mut |owner, at, _, value| visit(owner, at, value));
    }

    /// Calls `visit` with each bus value keyed in timeline time and the values it accepts: the
    /// gain, pan, send gains and effect parameters of each track in order, then the master gain
    /// and effect parameters, then the same of each bus in order.
    pub fn for_each_bus_value_mut(&mut self, visit: &mut BusVisit<'_>) {
        for (position, track) in self.timeline.tracks.iter_mut().enumerate() {
            let owner = TimelineOwner::Track {
                track: position,
                id: &track.id,
            };
            visit(
                owner,
                "TrackAudio.gain",
                Domain::GAIN,
                &mut track.audio.gain,
            );
            visit(owner, "TrackAudio.pan", Domain::PAN, &mut track.audio.pan);
            for send in &mut track.audio.sends {
                visit(owner, "AudioSend.gain", Domain::GAIN, &mut send.gain);
            }
            effect_values(&mut track.audio.effects, &mut |at, domain, value| {
                visit(owner, at, domain, value);
            });
        }
        visit(
            TimelineOwner::Master,
            "MasterAudio.gain",
            Domain::GAIN,
            &mut self.audio.gain,
        );
        effect_values(&mut self.audio.effects, &mut |at, domain, value| {
            visit(TimelineOwner::Master, at, domain, value);
        });
        for (position, bus) in self.audio.buses.iter_mut().enumerate() {
            let owner = TimelineOwner::Bus {
                bus: position,
                id: &bus.id,
            };
            visit(owner, "AudioBus.gain", Domain::GAIN, &mut bus.gain);
            visit(owner, "AudioBus.pan", Domain::PAN, &mut bus.pan);
            for send in &mut bus.sends {
                visit(owner, "AudioSend.gain", Domain::GAIN, &mut send.gain);
            }
            effect_values(&mut bus.effects, &mut |at, domain, value| {
                visit(owner, at, domain, value);
            });
        }
    }

    /// Calls `visit` with every reference from one part of the timeline to a clip: mattes,
    /// transition clips and `via: { clip }` bindings, in the order of
    /// [`Self::for_each_timeline_value_mut`].
    pub fn for_each_clip_reference_mut(
        &mut self,
        visit: &mut dyn FnMut(TimelineOwner<'_>, ClipReference, &mut ClipId),
    ) {
        for (position, track) in self.timeline.tracks.iter_mut().enumerate() {
            for clip in &mut track.clips {
                let owner = TimelineOwner::Clip {
                    track: position,
                    id: &clip.id,
                    range: clip.timeline_range,
                };
                if let Some(matte) = &mut clip.matte {
                    visit(owner, ClipReference::Matte, &mut matte.source);
                }
                clip_values(
                    &mut clip.visual,
                    &mut clip.masks,
                    &mut clip.audio,
                    &mut clip.time_map,
                    &mut |_, value| {
                        value.via_clips_mut(&mut |via| visit(owner, ClipReference::Via, via));
                    },
                );
            }
            for (index, transition) in track.transitions.iter_mut().enumerate() {
                let owner = TimelineOwner::Transition {
                    track: position,
                    index,
                    range: transition.timeline_range,
                };
                visit(
                    owner,
                    ClipReference::TransitionFrom,
                    &mut transition.from_clip,
                );
                visit(owner, ClipReference::TransitionTo, &mut transition.to_clip);
                transition.for_each_timeline_value_mut(&mut |_, value| {
                    value.via_clips_mut(&mut |via| visit(owner, ClipReference::Via, via));
                });
            }
        }
        self.for_each_bus_value_mut(&mut |owner, _, _, value| {
            value.via_clips_mut(&mut |via| visit(owner, ClipReference::Via, via));
        });
    }
}
