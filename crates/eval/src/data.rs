//! Reads data sets at render time for the `data` value mode and picture corrections.
//!
//! A source-anchored set is read at the source time its reader shows (a clip's picture time
//! map, or a media node's start plus composition time), so a bound value follows the picture
//! through any time map.

use crate::time_curve::Motion;
use alpha2_model::{
    Clip, ClipId, DataAnchor, DataBinding, DataInterpolation, DataKind, DataMeasure, DataSamples,
    DataSet, DataSetId, DataSpace, DataValues, DataVia, NodeId, Project, TimeMap, Vec2,
};
use alpha2_time::MediaTime;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// Data sets and clips by id, with each set's displayed picture size.
#[derive(Clone, Debug, Default)]
pub struct DataIndex {
    sets: HashMap<DataSetId, usize>,
    clips: HashMap<ClipId, (usize, usize)>,
    curve_cuts: HashMap<ClipId, OnceLock<Vec<i64>>>,
    /// Per set, its source picture's displayed size from `made_from`, else the source fingerprint.
    picture_sizes: Vec<Option<(u32, u32)>>,
    known_samples: Vec<KnownSamples>,
    path_measures: crate::path_measures::PathMeasures,
    joins: Arc<crate::joins::Joins>,
}

impl DataIndex {
    /// Indexes `project`'s data sets and clips. Empty when the project has no data.
    #[must_use]
    pub fn new(project: &Project) -> Self {
        Self::after(project, &Arc::new(crate::joins::Joins::of(project)), None)
    }

    pub(crate) fn after(
        project: &Project,
        joins: &Arc<crate::joins::Joins>,
        previous: Option<(&Project, &Self)>,
    ) -> Self {
        if project.data.is_empty() {
            return Self::default();
        }
        let sources = project
            .sources
            .iter()
            .map(|source| (&source.id, source))
            .collect::<HashMap<_, _>>();
        let video_size = |fingerprint: Option<&alpha2_model::MediaFingerprint>| {
            fingerprint
                .and_then(|fingerprint| fingerprint.streams.as_ref())
                .and_then(|streams| streams.video.as_ref())
                .filter(|video| video.width > 0 && video.height > 0)
                .map(|video| (video.width, video.height))
        };
        Self {
            sets: project
                .data
                .iter()
                .enumerate()
                .map(|(index, set)| (set.id.clone(), index))
                .collect(),
            clips: project
                .timeline
                .tracks
                .iter()
                .enumerate()
                .flat_map(|(track, entry)| {
                    entry
                        .clips
                        .iter()
                        .enumerate()
                        .map(move |(clip, value)| (value.id.clone(), (track, clip)))
                })
                .collect(),
            curve_cuts: project
                .timeline
                .tracks
                .iter()
                .flat_map(|track| &track.clips)
                .filter(|clip| matches!(clip.time_map, TimeMap::Curve { .. }))
                .map(|clip| (clip.id.clone(), OnceLock::new()))
                .collect(),
            picture_sizes: project
                .data
                .iter()
                .map(|set| {
                    video_size(set.made_from.as_ref()).or_else(|| {
                        set.anchor
                            .source()
                            .and_then(|source| sources.get(source))
                            .and_then(|source| video_size(source.fingerprint.as_ref()))
                    })
                })
                .collect(),
            known_samples: project
                .data
                .iter()
                .map(|set| {
                    previous
                        .and_then(|(project, index)| index.known_samples_of(project, set))
                        .unwrap_or_default()
                })
                .collect(),
            path_measures: crate::path_measures::PathMeasures::default(),
            joins: Arc::clone(joins),
        }
    }

    #[cfg(test)]
    pub(crate) fn known_samples_if_built(&self, set: usize) -> Option<Arc<[Vec<usize>]>> {
        self.known_samples[set].by_channel.get().cloned()
    }

    fn known_samples_of(&self, project: &Project, set: &DataSet) -> Option<KnownSamples> {
        let (own, index) = self.set(project, &set.id)?;
        let known = self.known_samples.get(index)?;
        (known.is_built() && own.values == set.values).then(|| known.clone())
    }

    pub(crate) fn set<'p>(
        &self,
        project: &'p Project,
        id: &DataSetId,
    ) -> Option<(&'p DataSet, usize)> {
        let index = *self.sets.get(id)?;
        project.data.get(index).map(|set| (set, index))
    }

    pub(crate) fn clip<'p>(&self, project: &'p Project, id: &ClipId) -> Option<&'p Clip> {
        let (track, clip) = *self.clips.get(id)?;
        project.timeline.tracks.get(track)?.clips.get(clip)
    }

    pub(crate) fn joins(&self) -> &crate::joins::Joins {
        &self.joins
    }

    fn placement<'a>(&'a self, clip: &'a Clip) -> crate::Placement<'a> {
        self.joins.placement(clip)
    }

    fn curve_cuts(&self, clip: &Clip) -> &[i64] {
        let Some(cuts) = self.curve_cuts.get(&clip.id) else {
            return &[];
        };
        cuts.get_or_init(|| {
            let (start, end) = (
                clip.timeline_range.start().ticks(),
                clip.timeline_range.end().ticks(),
            );
            crate::TimeCurve::of(&clip.time_map)
                .and_then(|curve| curve.cuts(start, end, crate::retime::MAX_STRETCHES))
                .unwrap_or_default()
        })
    }
}

/// What a sampled value reads data through, the project's data sets and the clock of its place.
#[derive(Clone, Copy)]
pub struct SampleContext<'a> {
    scope: Option<Scope<'a>>,
}

#[derive(Clone, Copy)]
struct Scope<'a> {
    project: &'a Project,
    index: &'a DataIndex,
    nodes: Option<Nodes<'a>>,
    shown_by: Option<(crate::composition::ShowingClip<'a>, MediaTime)>,
}

/// Where a composition-time value finds the `media` node it reads through.
#[derive(Clone, Copy)]
enum Nodes<'a> {
    /// A step of a compiled plan, whose inlined path names the node's siblings.
    Step(&'a crate::CompositionPlan, usize),
    /// A composition's own nodes.
    Composition(&'a alpha2_model::Composition),
}

impl Nodes<'_> {
    fn reader(&self, via: &NodeId) -> Option<crate::composition::Reader<'_>> {
        use crate::composition::Reader;
        match self {
            Self::Step(plan, step) => plan.reader(*step, via),
            Self::Composition(composition) => {
                composition.nodes.iter().find_map(|node| match &node.op {
                    alpha2_model::NodeOp::Media {
                        start, time_map, ..
                    } if &node.id == via => Some(Reader::Media(
                        time_map
                            .as_ref()
                            .map_or(crate::MediaClock::Start(*start), crate::MediaClock::Map),
                    )),
                    alpha2_model::NodeOp::Clip {} if &node.id == via => {
                        Some(Reader::Clip { shown: true })
                    }
                    _ => None,
                })
            }
        }
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Step(a, i), Self::Step(b, j)) => std::ptr::eq(*a, *b) && i == j,
            (Self::Composition(a), Self::Composition(b)) => std::ptr::eq(*a, *b),
            _ => false,
        }
    }
}

/// Two contexts are equal when they read the same project, index and node starts.
impl PartialEq for SampleContext<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (&self.scope, &other.scope) {
            (None, None) => true,
            (Some(left), Some(right)) => {
                std::ptr::eq(left.project, right.project)
                    && std::ptr::eq(left.index, right.index)
                    && match (left.nodes, right.nodes) {
                        (None, None) => true,
                        (Some(a), Some(b)) => a.same(&b),
                        _ => false,
                    }
                    && left.shown_by == right.shown_by
            }
            _ => false,
        }
    }
}

impl std::fmt::Debug for SampleContext<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SampleContext")
            .field("data", &self.scope.is_some())
            .finish()
    }
}

impl<'a> SampleContext<'a> {
    /// No data, so a bound value evaluates as having no samples.
    pub const NONE: SampleContext<'static> = SampleContext { scope: None };

    pub(crate) fn path_measures(&self) -> Option<&'a crate::path_measures::PathMeasures> {
        self.scope.map(|scope| &scope.index.path_measures)
    }

    /// Timeline-time places of `project`.
    #[must_use]
    pub const fn timeline(project: &'a Project, index: &'a DataIndex) -> Self {
        Self {
            scope: Some(Scope {
                project,
                index,
                nodes: None,
                shown_by: None,
            }),
        }
    }

    /// Composition-time places of `composition`, read through its own `media` nodes.
    #[must_use]
    pub const fn composition(
        project: &'a Project,
        index: &'a DataIndex,
        composition: &'a alpha2_model::Composition,
    ) -> Self {
        Self {
            scope: Some(Scope {
                project,
                index,
                nodes: Some(Nodes::Composition(composition)),
                shown_by: None,
            }),
        }
    }

    /// The same data read at step `step` of `plan`, whose settings are in composition time and
    /// read through the `media` steps inlined beside it.
    #[must_use]
    pub fn for_step(&self, plan: &'a crate::CompositionPlan, step: usize) -> Self {
        Self {
            scope: self.scope.map(|scope| Scope {
                nodes: Some(Nodes::Step(plan, step)),
                shown_by: None,
                ..scope
            }),
        }
    }

    pub(crate) fn shown_by(
        &self,
        clip: Option<(crate::composition::ShowingClip<'a>, MediaTime)>,
    ) -> Self {
        Self {
            scope: self.scope.map(|scope| Scope {
                shown_by: clip,
                ..scope
            }),
        }
    }

    /// The same data read at timeline-time places.
    #[must_use]
    pub fn for_timeline(&self) -> Self {
        Self {
            scope: self.scope.map(|scope| Scope {
                nodes: None,
                shown_by: None,
                ..scope
            }),
        }
    }

    /// The canvas width over height, or 1 without a project.
    fn canvas_aspect(&self) -> f64 {
        self.scope.map_or(1.0, |scope| {
            f64::from(scope.project.settings.width) / f64::from(scope.project.settings.height)
        })
    }
}

/// A similarity of a clip's picture, sampled from a correction's data set.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Correction {
    /// Translation in fractions of the displayed picture's width and height.
    pub translate: Vec2,
    /// Clockwise rotation in degrees about the picture's center.
    pub rotation_degrees: f32,
    /// Uniform scale about the picture's center.
    pub scale: f32,
    /// The picture's size as a fraction of the canvas-shaped layer it is contain-fitted into.
    pub picture: Vec2,
}

impl Correction {
    /// Applies the correction to a point in the layer's normalized coordinates. `aspect` is the
    /// layer's width over height; rotation and scale act in pixel space about the center.
    #[must_use]
    pub fn apply(&self, point: Vec2, aspect: f64) -> Vec2 {
        let (sin, cos) = libm::sincos(f64::from(self.rotation_degrees).to_radians());
        let scale = f64::from(self.scale);
        let x = (f64::from(point.x) - 0.5) * aspect;
        let y = f64::from(point.y) - 0.5;
        let turned_x = scale * (cos * x - sin * y);
        let turned_y = scale * (sin * x + cos * y);
        Vec2::new(
            finite(
                0.5 + turned_x / aspect + f64::from(self.translate.x) * f64::from(self.picture.x),
            ),
            finite(0.5 + turned_y + f64::from(self.translate.y) * f64::from(self.picture.y)),
        )
    }
}

#[allow(clippy::cast_possible_truncation)]
fn finite(value: f64) -> f32 {
    if value.is_finite() {
        value.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
    } else {
        0.0
    }
}

/// The displayed picture's size as a fraction of a canvas-shaped layer it is contain-fitted
/// into, as the renderer centres it.
#[must_use]
pub fn contained_picture(picture: (u32, u32), canvas_aspect: f64) -> Vec2 {
    let picture_aspect = f64::from(picture.0) / f64::from(picture.1);
    if picture_aspect >= canvas_aspect {
        Vec2::new(1.0, finite(canvas_aspect / picture_aspect))
    } else {
        Vec2::new(finite(picture_aspect / canvas_aspect), 1.0)
    }
}

/// A point normalized to the displayed picture, in the normalized coordinates of the layer the
/// picture is contain-fitted into.
fn picture_to_layer(point: Vec2, picture: Vec2) -> Vec2 {
    Vec2::new(
        finite(0.5 + (f64::from(point.x) - 0.5) * f64::from(picture.x)),
        finite(0.5 + (f64::from(point.y) - 0.5) * f64::from(picture.y)),
    )
}

/// The value of `channel` at `time`, `arity` numbers, with the data rules: `hold` takes the
/// sample at or before `time`, `linear` interpolates between two known neighbours, a lost
/// sample holds the last known value, and times outside the samples clamp. `None` when the
/// channel has no known value.
#[must_use]
pub fn sample_channel(
    samples: &DataSamples,
    channel: usize,
    arity: usize,
    time: MediaTime,
) -> Option<Vec<f32>> {
    sample_with(samples, (channel, arity), time, |current| {
        let known = |sample: &usize| is_known(samples, channel, arity, *sample);
        let next = current.map_or(0, |current| current + 1);
        (0..next)
            .rev()
            .find(known)
            .or_else(|| (next..samples.times.len()).find(known))
    })
}

fn is_known(samples: &DataSamples, channel: usize, arity: usize, sample: usize) -> bool {
    let width = samples.channels.len().max(1) * arity;
    let first = samples.values.get(sample * width + channel * arity);
    first.is_some_and(Option::is_some)
}

#[derive(Clone, Debug, Default)]
pub(crate) struct KnownSamples {
    by_channel: OnceLock<Arc<[Vec<usize>]>>,
}

impl KnownSamples {
    fn is_built(&self) -> bool {
        self.by_channel.get().is_some()
    }

    pub(crate) fn of(&self, samples: &DataSamples, channel: usize, arity: usize) -> &[usize] {
        self.by_channel
            .get_or_init(|| {
                (0..samples.channels.len().max(1))
                    .map(|channel| {
                        (0..samples.times.len())
                            .filter(|sample| is_known(samples, channel, arity, *sample))
                            .collect()
                    })
                    .collect()
            })
            .get(channel)
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn sample(
        &self,
        samples: &DataSamples,
        channel: usize,
        arity: usize,
        time: MediaTime,
    ) -> Option<Vec<f32>> {
        sample_with(samples, (channel, arity), time, |current| {
            let known = self.of(samples, channel, arity);
            let passed = known.partition_point(|sample| Some(*sample) <= current);
            known.get(passed.saturating_sub(1)).copied()
        })
    }
}

fn sample_with(
    samples: &DataSamples,
    (channel, arity): (usize, usize),
    time: MediaTime,
    known_near: impl Fn(Option<usize>) -> Option<usize>,
) -> Option<Vec<f32>> {
    let width = samples.channels.len().max(1) * arity;
    let at = |sample: usize| -> Option<&[Option<f32>]> {
        let start = sample * width + channel * arity;
        samples.values.get(start..start + arity)
    };
    let known = |sample: usize| at(sample).filter(|values| values[0].is_some());
    let collect =
        |values: &[Option<f32>]| values.iter().map(|value| value.unwrap_or(0.0)).collect();
    let next = samples.times.partition_point(|sample| *sample <= time);
    let Some(current) = next.checked_sub(1) else {
        return known_near(None).and_then(known).map(collect);
    };
    if let Some(left) = known(current) {
        if samples.interpolation == DataInterpolation::Linear
            && samples.times[current] < time
            && let Some(right) = known(next)
        {
            // The keyframe interpolation, so a baked binding evaluates alike.
            let amount = crate::animation::interpolation_amount(
                samples.times[current],
                samples.times[next],
                time,
            );
            return Some(
                left.iter()
                    .zip(right)
                    .map(|(from, to)| {
                        crate::animation::interpolate_f32(
                            from.unwrap_or(0.0),
                            to.unwrap_or(0.0),
                            amount,
                        )
                    })
                    .collect(),
            );
        }
        return Some(collect(left));
    }
    known_near(Some(current)).and_then(known).map(collect)
}

pub(crate) struct ReadAt {
    pub(crate) anchor: MediaTime,
    pub(crate) between_known_samples: bool,
}

pub(crate) fn read_at(
    binding: &DataBinding,
    time: MediaTime,
    context: &SampleContext<'_>,
) -> Option<ReadAt> {
    let scope = context.scope?;
    let (set, _) = scope.index.set(scope.project, &binding.data)?;
    let samples = set.values.samples()?;
    let (channel, arity) = (samples.channel(&binding.channel)?, set.kind().arity()?);
    let anchor = anchor_time(&scope, set, binding, time)?;
    let next = samples.times.partition_point(|sample| *sample <= anchor);
    let known = |sample| is_known(samples, channel, arity, sample);
    Some(ReadAt {
        anchor,
        between_known_samples: next == 0
            || next == samples.times.len()
            || (known(next - 1) && known(next)),
    })
}

/// The anchor time a binding reads at when its place is sampled at `time`.
fn anchor_time(
    scope: &Scope<'_>,
    set: &DataSet,
    binding: &DataBinding,
    time: MediaTime,
) -> Option<MediaTime> {
    match (&set.anchor, &binding.via) {
        (DataAnchor::Timeline, _) => Some(time),
        (DataAnchor::Source { .. }, Some(DataVia::Clip(clip))) => {
            let clip = scope.index.clip(scope.project, clip)?;
            scope
                .index
                .placement(clip)
                .picture_time(scope.project.settings.frame_rate, time)
        }
        (DataAnchor::Source { .. }, Some(DataVia::Node(node))) => {
            match scope.nodes?.reader(node)? {
                crate::composition::Reader::Media(clock) => Some(clock.source_time(time)),
                crate::composition::Reader::Clip { shown: false } => None,
                crate::composition::Reader::Clip { shown: true } => {
                    let (clip, frame) = scope.shown_by?;
                    clip.shifted_source_time(MediaTime(time.ticks().saturating_sub(frame.ticks())))
                }
            }
        }
        (DataAnchor::Source { .. }, None) => None,
    }
}

/// The kind of the data set `binding` follows, if it exists.
#[must_use]
pub fn bound_kind(binding: &DataBinding, context: &SampleContext<'_>) -> Option<DataKind> {
    let scope = context.scope?;
    scope
        .index
        .set(scope.project, &binding.data)
        .map(|(set, _)| set.kind())
}

/// A scalar binding's value at `time`, remapped; `None` without a value.
#[must_use]
pub fn bound_scalar(
    binding: &DataBinding,
    time: MediaTime,
    context: &SampleContext<'_>,
) -> Option<f32> {
    let scope = context.scope?;
    let (set, index) = scope.index.set(scope.project, &binding.data)?;
    let DataValues::Scalars(samples) = &set.values else {
        return None;
    };
    let at = anchor_time(&scope, set, binding, time)?;
    let known = &scope.index.known_samples[index];
    let value = *known
        .sample(samples, samples.channel(&binding.channel)?, 1, at)?
        .first()?;
    Some(binding.remap.map_or(value, |remap| remap.apply(value)))
}

/// A two-component binding's value at `time`, a point in its space plus its offset or a scalar in
/// both components. `None` without a value.
#[must_use]
pub fn bound_vec2(
    binding: &DataBinding,
    time: MediaTime,
    context: &SampleContext<'_>,
) -> Option<Vec2> {
    let scope = context.scope?;
    let (set, index) = scope.index.set(scope.project, &binding.data)?;
    match &set.values {
        DataValues::Scalars(_) => {
            bound_scalar(binding, time, context).map(|value| Vec2::new(value, value))
        }
        DataValues::Points(samples) => {
            let at = anchor_time(&scope, set, binding, time)?;
            let known = &scope.index.known_samples[index];
            let values = known.sample(samples, samples.channel(&binding.channel)?, 2, at)?;
            let point = Vec2::new(values[0], values[1]);
            let placed = match (&set.anchor, binding.space) {
                (DataAnchor::Timeline, _) | (_, None) => point,
                (DataAnchor::Source { .. }, Some(space)) => {
                    let aspect = context.canvas_aspect();
                    let picture = scope.index.picture_sizes[index]
                        .map_or(Vec2::new(1.0, 1.0), |size| contained_picture(size, aspect));
                    let canvas_clip = match (space, &binding.via) {
                        (DataSpace::Canvas, Some(DataVia::Clip(clip))) => {
                            Some(scope.index.clip(scope.project, clip)?)
                        }
                        _ => None,
                    };
                    match (binding.measure, canvas_clip) {
                        (DataMeasure::Position, None) => picture_to_layer(point, picture),
                        (DataMeasure::Position, Some(clip)) => {
                            layer_to_canvas(clip, picture_to_layer(point, picture), time, context)
                        }
                        (DataMeasure::Extent, None) => extent_on_layer(point, picture),
                        (DataMeasure::Extent, Some(clip)) => {
                            extent_on_canvas(clip, extent_on_layer(point, picture), time, context)
                        }
                    }
                }
            };
            let [x, y] = binding.offset.unwrap_or_default();
            Some(Vec2::new(placed.x + x, placed.y + y))
        }
        DataValues::Similarity(_) | DataValues::Words(_) | DataValues::Intervals(_) => None,
    }
}

fn extent_on_layer(extent: Vec2, picture: Vec2) -> Vec2 {
    Vec2::new(
        finite(f64::from(extent.x) * f64::from(picture.x)),
        finite(f64::from(extent.y) * f64::from(picture.y)),
    )
}

fn extent_on_canvas(
    clip: &Clip,
    extent: Vec2,
    time: MediaTime,
    context: &SampleContext<'_>,
) -> Vec2 {
    let corrected = correction_at(clip, time, context)
        .map_or(1.0, |correction| f64::from(correction.scale).abs());
    let visual = crate::sample_visual(&clip.visual, time, context.canvas_aspect(), context);
    Vec2::new(
        finite(f64::from(extent.x) * corrected * f64::from(visual.scale.x).abs()),
        finite(f64::from(extent.y) * corrected * f64::from(visual.scale.y).abs()),
    )
}

/// A point of `clip`'s layer at `time` in normalized canvas coordinates: through its correction,
/// then its evaluated visual, as the compositor places the layer.
fn layer_to_canvas(clip: &Clip, layer: Vec2, time: MediaTime, context: &SampleContext<'_>) -> Vec2 {
    let aspect = context.canvas_aspect();
    let corrected = correction_at(clip, time, context)
        .map_or(layer, |correction| correction.apply(layer, aspect));
    let visual = crate::sample_visual(&clip.visual, time, aspect, context);
    let (sin, cos) = libm::sincos(f64::from(visual.rotation_degrees).to_radians());
    let x =
        (f64::from(corrected.x) - f64::from(visual.anchor.x)) * f64::from(visual.scale.x) * aspect;
    let y = (f64::from(corrected.y) - f64::from(visual.anchor.y)) * f64::from(visual.scale.y);
    Vec2::new(
        finite(f64::from(visual.position.x) + (cos * x - sin * y) / aspect),
        finite(f64::from(visual.position.y) + sin * x + cos * y),
    )
}

/// `clip`'s correction at timeline `time`, if it has one with a value there.
#[must_use]
pub fn correction_at(
    clip: &Clip,
    time: MediaTime,
    context: &SampleContext<'_>,
) -> Option<Correction> {
    let scope = context.scope?;
    clip_correction(&clip.visual, scope.index.placement(clip), time, context)
}

/// The correction `visual` names at timeline `time`, for a clip at `placement`.
pub(crate) fn clip_correction(
    visual: &alpha2_model::VisualProperties,
    placement: crate::Placement<'_>,
    time: MediaTime,
    context: &SampleContext<'_>,
) -> Option<Correction> {
    let reference = visual.correction.as_ref()?;
    let scope = context.scope?;
    let (set, index) = scope.index.set(scope.project, &reference.data)?;
    let DataValues::Similarity(samples) = &set.values else {
        return None;
    };
    let at = placement.picture_time(scope.project.settings.frame_rate, time)?;
    let known = &scope.index.known_samples[index];
    let values = known.sample(samples, 0, DataKind::Similarity.arity().unwrap_or(4), at)?;
    let picture = scope.index.picture_sizes[index].map_or(Vec2::new(1.0, 1.0), |size| {
        contained_picture(size, context.canvas_aspect())
    });
    Some(Correction {
        translate: Vec2::new(values[0], values[1]),
        rotation_degrees: values[2],
        scale: values[3],
        picture,
    })
}

pub(crate) fn next_data_knot(
    binding: &DataBinding,
    after: MediaTime,
    context: &SampleContext<'_>,
) -> Option<MediaTime> {
    let change = next_data_change(binding, after, context);
    let follows_a_bend = || {
        let scope = context.scope?;
        let (set, _) = scope.index.set(scope.project, &binding.data)?;
        let linear = set.values.samples()?.interpolation == DataInterpolation::Linear;
        let (DataAnchor::Source { .. }, Some(DataVia::Clip(clip))) = (&set.anchor, &binding.via)
        else {
            return None;
        };
        let clip = scope.index.clip(scope.project, clip)?;
        let next = MediaTime(after.ticks().checked_add(1)?);
        let inside = clip.timeline_range.contains(after) && clip.timeline_range.contains(next);
        let bends = crate::TimeCurve::of(&clip.time_map)?.motion_at(after.ticks()) == Motion::Bend;
        (linear && inside && bends).then_some(next)
    };
    follows_a_bend().or(change)
}

/// The first tick after `after` at which a timeline-time binding can read another sample: a
/// sample time passing under the reader's time map, a loop pass starting or, for a `linear`
/// binding read through a time curve, a keyframe of the curve, a turn of the shown time or a
/// jump of a `steps` segment. Between two such ticks a `hold` binding is constant and a
/// `linear` one changes linearly with timeline time, except inside a segment of a time curve
/// that bends. `None` when the value never changes again.
#[must_use]
pub fn next_data_change(
    binding: &DataBinding,
    after: MediaTime,
    context: &SampleContext<'_>,
) -> Option<MediaTime> {
    let scope = context.scope?;
    let (set, _) = scope.index.set(scope.project, &binding.data)?;
    let samples = set.values.samples()?;
    let times = &samples.times;
    match (&set.anchor, &binding.via) {
        (DataAnchor::Timeline, _) => times
            .get(times.partition_point(|time| *time <= after))
            .copied(),
        (DataAnchor::Source { .. }, Some(DataVia::Clip(clip))) => {
            let clip = scope.index.clip(scope.project, clip)?;
            let rate = scope.project.settings.frame_rate;
            let (start, end) = (
                clip.timeline_range.start().ticks(),
                clip.timeline_range.end().ticks(),
            );
            if after.ticks() >= end {
                return None;
            }
            if after.ticks() < start {
                return Some(clip.timeline_range.start());
            }
            let placement = scope.index.placement(clip);
            let shown = |tick: i64| {
                placement
                    .picture_time(rate, MediaTime(tick))
                    .map_or(i64::MIN, MediaTime::ticks)
            };
            let index_at = |tick: i64| times.partition_point(|time| time.ticks() <= shown(tick));
            let held = samples.interpolation == DataInterpolation::Hold;
            let on_stairs = !held
                && crate::TimeCurve::of(&clip.time_map)
                    .is_some_and(|curve| curve.motion_at(after.ticks()) == Motion::Stairs);
            let (current, now) = (index_at(after.ticks()), shown(after.ticks()));
            let changed = |tick: i64| {
                if on_stairs {
                    shown(tick) != now
                } else {
                    index_at(tick) != current
                }
            };
            let cuts = scope.index.curve_cuts(clip);
            let run_end = |tick: i64| match &clip.time_map {
                TimeMap::Loop { .. } => clip.source_range.duration().map_or(end, |length| {
                    let passed = (tick - start) / length.ticks().max(1) + 1;
                    start.saturating_add(passed.saturating_mul(length.ticks()))
                }),
                TimeMap::Curve { .. } => cuts
                    .get(cuts.partition_point(|cut| *cut <= tick))
                    .copied()
                    .unwrap_or(end),
                TimeMap::Forward | TimeMap::Reverse | TimeMap::Freeze { .. } => end,
            };
            let passes_run_ends = held && matches!(clip.time_map, TimeMap::Curve { .. });
            let mut low = after.ticks() + 1;
            loop {
                let high = run_end(low - 1).min(end);
                if changed(high - 1) {
                    return Some(MediaTime(crate::retime::first_reached(low, high, changed)));
                }
                if high >= end {
                    return None;
                }
                if !passes_run_ends || changed(high) {
                    return Some(MediaTime(high));
                }
                low = high + 1;
            }
        }
        (DataAnchor::Source { .. }, _) => None,
    }
}
