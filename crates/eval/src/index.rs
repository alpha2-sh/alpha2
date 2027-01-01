//! The per-snapshot interval index that frame and audio evaluation query.
//!
//! The evaluator has no GPU, decoder, filesystem, clock or global state. A host builds an
//! [`ActiveIndex`] once per immutable [`Project`] and may evaluate any timestamp on any thread.

use crate::{EvalError, IndexedCaptions, IndexedClip, IndexedTransition, IntervalNode, build_tree};
use alpha2_media::SourceId;
use alpha2_model::{
    Animated, ClipId, CompositionId, FrameInterpolation, Project, ProjectId, TimeMap, TrackKind,
    ValidProject, Vec2,
};
use alpha2_time::TimeRange;

/// A precomputed interval index for a validated project snapshot.
#[derive(Clone, Debug)]
pub struct ActiveIndex {
    pub(crate) project_id: ProjectId,
    pub(crate) nodes: Vec<IntervalNode>,
    pub(crate) root: Option<usize>,
    pub(crate) transitions: Vec<IndexedTransition>,
    /// Caption tracks in track order.
    pub(crate) captions: Vec<IndexedCaptions>,
    /// The most clips active at any one instant.
    pub(crate) max_active: usize,
    /// The project's data sets and clips by id, for data bindings.
    pub(crate) data: crate::DataIndex,
    /// Whether the compositions together exceed [`crate::MAX_PLAN_BYTES`], so none draws.
    pub(crate) plans_too_large: bool,
    pub(crate) opaque_sources: std::collections::HashMap<SourceId, crate::OpaqueSource>,
    joins: std::sync::Arc<crate::joins::Joins>,
    curve_stretches: std::collections::HashMap<ClipId, CurveStretches>,
    source_reductions: std::sync::OnceLock<crate::SourceReductions>,
    generators: crate::composition::PlannedGenerators,
}

#[derive(Clone, Debug)]
struct CurveStretches {
    track: usize,
    clip: usize,
    stretches: std::sync::OnceLock<Vec<crate::Stretch>>,
}

impl ActiveIndex {
    /// Tells the index which sources have only opaque pictures, replacing what it was told
    /// before. A source not named may be transparent, so its clips hide nothing under them.
    pub fn set_opaque_sources(
        &mut self,
        sources: std::collections::HashMap<SourceId, crate::OpaqueSource>,
    ) {
        self.opaque_sources = sources;
    }

    /// Forgets that `source` is opaque and of a known shape, until [`Self::set_opaque_sources`]
    /// tells it again. Returns whether it was told.
    pub fn withdraw_opaque_source(&mut self, source: &SourceId) -> bool {
        self.opaque_sources.remove(source).is_some()
    }

    /// What [`Self::set_opaque_sources`] was told.
    #[must_use]
    pub const fn opaque_sources(
        &self,
    ) -> &std::collections::HashMap<SourceId, crate::OpaqueSource> {
        &self.opaque_sources
    }

    /// The data index for sampling `project`'s timeline-time values; `project` must be the one
    /// this index was built from.
    #[must_use]
    pub fn sample_context<'a>(
        &'a self,
        project: &'a alpha2_model::Project,
    ) -> crate::SampleContext<'a> {
        crate::SampleContext::timeline(project, &self.data)
    }

    /// The host-supplied sources of clips in `range` that would hide what lies under them if their
    /// pictures were opaque and of the canvas's shape. No other file is worth opening for
    /// [`Self::set_opaque_sources`].
    #[must_use]
    pub fn possible_covers(&self, range: TimeRange) -> std::collections::BTreeSet<&SourceId> {
        let entries = || {
            self.nodes
                .iter()
                .map(IntervalNode::entry)
                .filter(|entry| entry.track_kind == TrackKind::Video)
        };
        let Some(lowest) = entries()
            .filter(|entry| {
                !entry.never_drawn && entry.timeline_range.intersection(range).is_some()
            })
            .map(|entry| entry.track_order)
            .chain(self.captions.iter().map(|track| track.track_order))
            .min()
        else {
            return std::collections::BTreeSet::new();
        };
        entries()
            .filter(|entry| {
                entry.track_order > lowest
                    && entry.timeline_range.intersection(range).is_some()
                    && may_cover(entry)
            })
            .map(|entry| &entry.source_id)
            .collect()
    }

    /// The project's data sets and clips by id.
    #[must_use]
    pub const fn data(&self) -> &crate::DataIndex {
        &self.data
    }

    /// How the sound of `clip` goes on over the cuts beside it; `None` where it neither goes on
    /// from a clip before nor into one after.
    #[must_use]
    pub fn joined_sound(&self, clip: &ClipId) -> Option<crate::JoinedSound<'_>> {
        self.joins
            .sound(clip)
            .map(crate::joins::SoundingClip::joined)
    }

    /// The stretches of a clip whose time map is a curve ([`crate::ClipTimes::stretches`]),
    /// worked out on first use. Of clips whose sound is read as that of one clip, the stretches
    /// of that one. Empty for any other clip; `project` must be the one this index was built
    /// from.
    #[must_use]
    pub fn curve_stretches(&self, project: &Project, clip: &ClipId) -> &[crate::Stretch] {
        let Some(entry) = self.curve_stretches.get(clip) else {
            return &[];
        };
        entry.stretches.get_or_init(|| {
            project
                .timeline
                .tracks
                .get(entry.track)
                .and_then(|track| track.clips.get(entry.clip))
                .and_then(|clip| {
                    let (timeline_range, source_range, time_map) =
                        self.joined_sound(&clip.id).map_or(
                            (clip.timeline_range, clip.source_range, &clip.time_map),
                            crate::JoinedSound::read,
                        );
                    crate::ClipTimes::new(
                        timeline_range,
                        source_range,
                        time_map,
                        project.settings.frame_rate,
                    )
                })
                .map(|times| times.stretches().to_vec())
                .unwrap_or_default()
        })
    }

    /// How much smaller than the canvas each source's picture may be stored, worked out on first
    /// use; `project` must be the one this index was built from.
    #[must_use]
    pub fn source_reductions(&self, project: &Project) -> &crate::SourceReductions {
        self.source_reductions
            .get_or_init(|| crate::SourceReductions::new(project, self))
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = &IndexedClip> {
        self.nodes.iter().map(IntervalNode::entry)
    }

    /// Validates `project` and builds its index. [`Self::of_valid`] takes one that was checked.
    ///
    /// # Errors
    ///
    /// Returns [`EvalError::InvalidProject`] when the model is invalid.
    pub fn build(project: &Project) -> Result<Self, EvalError> {
        #[cfg(test)]
        crate::tests::VALIDATIONS.set(crate::tests::VALIDATIONS.get() + 1);
        project.validate().map_err(EvalError::InvalidProject)?;
        Self::of_checked(project, None)
    }

    /// Builds the index of a validated project.
    ///
    /// # Errors
    ///
    /// Returns [`EvalError::InvalidProject`] when the words of a caption track derive more cues
    /// than a track holds.
    pub fn of_valid(project: &ValidProject) -> Result<Self, EvalError> {
        Self::of_checked(project, None)
    }

    /// [`Self::of_valid`], sharing with `previous` what was worked out from equal content:
    /// generator plans with the scenes they keep, and the known samples of data sets.
    /// `previous` is an index with the project it was built from.
    ///
    /// # Errors
    ///
    /// As [`Self::of_valid`].
    pub fn of_valid_after(
        project: &ValidProject,
        previous: Option<(&Project, &Self)>,
    ) -> Result<Self, EvalError> {
        Self::of_checked(project, previous)
    }

    #[allow(clippy::too_many_lines)]
    fn of_checked(
        project: &Project,
        previous: Option<(&Project, &Self)>,
    ) -> Result<Self, EvalError> {
        let mut entries = Vec::new();
        let mut transitions = Vec::new();
        let matte_sources = project.timeline.matte_sources();
        let joins = std::sync::Arc::new(crate::joins::Joins::of(project));
        let mixed = project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| &track.transitions)
            .flat_map(|transition| [&transition.from_clip, &transition.to_clip])
            .collect::<std::collections::HashSet<_>>();
        let lookup = crate::composition::Lookup::new(
            &project.compositions,
            &project.sources,
            (project.settings.width, project.settings.height),
        )
        .reusing_equal_plans_of(previous.map(|(_, index)| &index.generators));
        let (plans, source_plans, plans_too_large) = compile_plans(project, &lookup);
        if plans_too_large {
            lookup.forget_planned();
        }
        let sources = project
            .sources
            .iter()
            .map(|source| (&source.id, source))
            .collect::<std::collections::HashMap<_, _>>();
        for (track_order, track) in project.timeline.tracks.iter().enumerate() {
            for (clip_order, clip) in track.clips.iter().enumerate() {
                // Validation guarantees the source exists.
                let source = sources.get(&clip.source_id).copied();
                let source_is_audible = source.is_some_and(alpha2_model::MediaSource::is_audible);
                let generated = lookup.generator(&clip.source_id);
                // A composition source is planned only if the clip's own composition draws the clip.
                let drawn = clip
                    .composition
                    .as_ref()
                    .is_none_or(|reference| lookup.reads().draws_clip(&reference.id));
                let is_matte = matte_sources.contains(&clip.id);
                let source_composition = source
                    .filter(|_| drawn)
                    .and_then(|source| source_composition_of(source, &source_plans));
                entries.push(IndexedClip {
                    clip_id: clip.id.clone(),
                    source_id: clip.source_id.clone(),
                    track_id: track.id.clone(),
                    track_kind: track.kind,
                    timeline_range: clip.timeline_range,
                    source_range: clip.source_range,
                    time_map: clip.time_map.clone(),
                    joined: joins.get(&clip.id).cloned(),
                    joined_sound: joins.sound(&clip.id).cloned(),
                    visual: clip.visual.clone(),
                    motion_blur: clip.motion_blur,
                    // Validation guarantees the composition exists.
                    composition: clip.composition.as_ref().and_then(|reference| {
                        plans
                            .get(&reference.id)
                            .map(|plan| crate::IndexedComposition {
                                plan: std::sync::Arc::clone(plan),
                                reference: reference.clone(),
                            })
                    }),
                    blend_mode: clip.blend_mode,
                    cache: clip.cache,
                    frame_interpolation: source
                        .filter(|source| source.kind == alpha2_model::MediaKind::Video)
                        .map_or(alpha2_model::FrameInterpolation::Hold, |_| {
                            clip.frame_interpolation
                        }),
                    masks: clip.masks.clone(),
                    matte: clip.matte.clone(),
                    is_matte,
                    never_drawn: !is_matte
                        && !mixed.contains(&clip.id)
                        && is_never_visible(&clip.visual),
                    adjustment: source
                        .is_some_and(|source| source.kind == alpha2_model::MediaKind::Adjustment),
                    audio: clip.audio.clone(),
                    source_is_audible,
                    generator: generated
                        .as_ref()
                        .map(|shared| std::sync::Arc::clone(&shared.generator)),
                    plan: generated.and_then(|shared| shared.plan),
                    source_composition,
                    track_order,
                    clip_order,
                });
            }
            transitions.extend(track.transitions.iter().enumerate().map(
                |(list_order, transition)| IndexedTransition {
                    from_clip: transition.from_clip.clone(),
                    to_clip: transition.to_clip.clone(),
                    timeline_range: transition.timeline_range,
                    easing: transition.easing.clone(),
                    effect: transition.effect.clone(),
                    track_order,
                    list_order,
                },
            ));
        }
        let mut shared_cues = crate::captions::SharedCues::default();
        let captions = project
            .timeline
            .tracks
            .iter()
            .enumerate()
            .filter_map(|(track_order, track)| {
                track.captions.as_ref().map(|captions| {
                    let cues = shared_cues
                        .of_track(project, &track.id, captions)
                        .map_err(EvalError::InvalidProject)?;
                    Ok(IndexedCaptions {
                        track_id: track.id.clone(),
                        track_order,
                        stack: std::sync::Arc::new(crate::CaptionStack::new(captions, cues)),
                    })
                })
            })
            .collect::<Result<_, EvalError>>()?;
        entries.sort_unstable_by_key(|entry| {
            (
                entry.timeline_range.start(),
                entry.track_order,
                entry.clip_order,
            )
        });
        let max_active = deepest_overlap(&entries);
        let (nodes, root) = build_tree(entries);
        transitions.sort_unstable_by_key(|transition| {
            (
                transition.timeline_range.start(),
                transition.track_order,
                transition.list_order,
            )
        });
        Ok(Self {
            project_id: project.id.clone(),
            nodes,
            root,
            transitions,
            captions,
            max_active,
            data: crate::DataIndex::after(
                project,
                &joins,
                previous.map(|(project, index)| (project, &index.data)),
            ),
            joins,
            generators: lookup.into_planned(),
            source_reductions: std::sync::OnceLock::new(),
            plans_too_large,
            opaque_sources: std::collections::HashMap::new(),
            curve_stretches: project
                .timeline
                .tracks
                .iter()
                .enumerate()
                .flat_map(|(track, entry)| {
                    entry
                        .clips
                        .iter()
                        .enumerate()
                        .map(move |(clip, value)| (track, clip, value))
                })
                .filter(|(_, _, value)| matches!(value.time_map, TimeMap::Curve { .. }))
                .map(|(track, clip, value)| {
                    (
                        value.id.clone(),
                        CurveStretches {
                            track,
                            clip,
                            stretches: std::sync::OnceLock::new(),
                        },
                    )
                })
                .collect(),
        })
    }

    /// The errors [`crate::evaluate`] would return in `range` because a clip shows a composition
    /// that cannot draw, one per clip, in the order the clips start. An export checks its range
    /// with this before its first frame instead of failing at the frame that shows the clip. When
    /// the compositions together exceed [`crate::MAX_PLAN_BYTES`] (see [`Self::plans_too_large`])
    /// only the first is listed, since the cause is the whole document.
    #[must_use]
    pub fn plan_errors(&self, range: TimeRange) -> Vec<EvalError> {
        let mut found = Vec::new();
        for entry in self.nodes.iter().map(IntervalNode::entry) {
            if entry.track_kind != alpha2_model::TrackKind::Video
                || entry.timeline_range.intersection(range).is_none()
            {
                continue;
            }
            let own = entry
                .composition
                .as_ref()
                .map(|indexed| (&indexed.reference.id, &indexed.plan));
            let shown = entry
                .source_composition
                .as_ref()
                .map(|(id, plan)| (id, plan));
            if let Some((composition, Err(reason))) = own
                .into_iter()
                .chain(shown)
                .map(|(id, plan)| (id, plan.as_ref().as_ref()))
                .find(|(_, plan)| plan.is_err())
            {
                found.push((
                    entry.timeline_range.start(),
                    entry.track_order,
                    EvalError::IncompleteComposition {
                        clip: entry.clip_id.clone(),
                        composition: composition.clone(),
                        reason: reason.clone(),
                    },
                ));
            }
        }
        found.sort_by_key(|(start, track, _)| (*start, *track));
        if self.plans_too_large {
            found.truncate(1);
        }
        found.into_iter().map(|(_, _, error)| error).collect()
    }

    /// Whether the project's compositions together exceed [`crate::MAX_PLAN_BYTES`], so none draws.
    #[must_use]
    pub const fn plans_too_large(&self) -> bool {
        self.plans_too_large
    }

    /// Returns the project identity used to build this index.
    #[must_use]
    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }

    /// Returns the number of clips indexed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns whether the index has no clips.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub(crate) fn composition_sources(&self) -> impl Iterator<Item = &SourceId> {
        self.drawn_plans()
            .into_iter()
            .flat_map(|plan| &plan.steps)
            .filter_map(|step| match &step.op {
                crate::StepOp::Media { source_id, .. } => Some(source_id),
                _ => None,
            })
    }

    fn drawn_plans(&self) -> Vec<&crate::CompositionPlan> {
        let mut seen = std::collections::HashSet::new();
        self.nodes
            .iter()
            .flat_map(|node| clip_plans(node.entry()))
            .flatten()
            .filter(|slot| seen.insert(std::sync::Arc::as_ptr(slot)))
            .filter_map(|slot| slot.as_ref().as_ref().ok())
            .collect()
    }

    /// Every effect invocation the project can draw: steps of each compiled composition (once
    /// each, in order of first use), each transition, and the effect generator of each clip
    /// that shows its own picture.
    pub fn effects(&self) -> impl Iterator<Item = &alpha2_model::ClipEffect> {
        self.drawn_plans()
            .into_iter()
            .flat_map(crate::CompositionPlan::effects)
            .chain(self.transitions.iter().map(|transition| &transition.effect))
            .chain(
                self.nodes
                    .iter()
                    .filter_map(|node| drawn_generator_effect(node.entry())),
            )
    }

    /// Peak number of concurrent host-source reads selected by `counted` in `range`, or 0.
    ///
    /// Each read (a clip's own source per [`crate::ActiveClip::needs_source`], a media step of
    /// its compositions, or a step drawing the clip at another time) gets its own decoder cursor
    /// in [`crate::frame_needs`], so this is the number of decoders active at once.
    #[must_use]
    pub fn peak_source_reads(
        &self,
        range: TimeRange,
        mut counted: impl FnMut(&SourceId) -> bool,
    ) -> usize {
        // Keyed by the shared plan allocation so each composition is counted once.
        let mut plan_reads = std::collections::HashMap::new();
        let mut events = Vec::new();
        for entry in self.nodes.iter().map(IntervalNode::entry) {
            let Some(span) = entry
                .timeline_range
                .intersection(range)
                .filter(|_| !entry.never_drawn)
            else {
                continue;
            };
            let [composition, source_composition] = clip_plans(entry);
            let mut reads = usize::from(draws_own_source(entry) && counted(&entry.source_id));
            if has_host_picture(entry) && counted(&entry.source_id) {
                reads += composition
                    .and_then(|slot| slot.as_ref().as_ref().ok())
                    .map_or(0, |plan| plan.shifted_clips().count());
            }
            for slot in [composition, source_composition].into_iter().flatten() {
                reads += *plan_reads
                    .entry(std::sync::Arc::as_ptr(slot))
                    .or_insert_with(|| {
                        slot.as_ref().as_ref().map_or(0, |plan| {
                            plan.steps
                                .iter()
                                .filter(|step| match &step.op {
                                    crate::StepOp::Media { source_id, .. } => counted(source_id),
                                    _ => false,
                                })
                                .count()
                        })
                    });
            }
            if reads > 0 {
                let delta = isize::try_from(reads).unwrap_or(isize::MAX);
                events.extend([(span.start(), delta), (span.end(), -delta)]);
            }
        }
        // Half-open ranges: ends sort before starts at the same instant.
        events.sort_unstable_by_key(|&(time, delta)| (time, delta.signum()));
        let mut active = 0_usize;
        let mut peak = 0;
        for (_, delta) in events {
            active = active.saturating_add_signed(delta);
            peak = peak.max(active);
        }
        peak
    }

    /// Every host-source read selected by `counted` over `range`, in index order, with readers
    /// named as in [`crate::frame_needs`]. These are the reads [`Self::peak_source_reads`] counts.
    ///
    /// A reader reads only inside its span, so a host can close its decoder once the span ends.
    /// Within the span it may still skip frames (deduplicated needs, unused mattes).
    #[must_use]
    pub fn source_reads(
        &self,
        range: TimeRange,
        mut counted: impl FnMut(&SourceId) -> bool,
    ) -> Vec<SourceRead> {
        let mut reads = Vec::new();
        for entry in self.nodes.iter().map(IntervalNode::entry) {
            let Some(span) = entry
                .timeline_range
                .intersection(range)
                .filter(|_| !entry.never_drawn)
            else {
                continue;
            };
            let read =
                |source_id: &SourceId, reader, interpolation: FrameInterpolation| SourceRead {
                    source_id: source_id.clone(),
                    clip_id: entry.clip_id.clone(),
                    reader,
                    span,
                    pictures: if interpolation.is_hold() { 1 } else { 2 },
                };
            if draws_own_source(entry) && counted(&entry.source_id) {
                reads.push(read(&entry.source_id, None, entry.frame_interpolation));
            }
            let [composition, source_composition] = clip_plans(entry);
            for (slot, of_source) in [(composition, false), (source_composition, true)] {
                let Some(Ok(plan)) = slot.map(|slot| slot.as_ref().as_ref()) else {
                    continue;
                };
                for step in &plan.steps {
                    let (source_id, interpolation) = match &step.op {
                        crate::StepOp::Media {
                            source_id,
                            frame_interpolation,
                            ..
                        } => (source_id, *frame_interpolation),
                        crate::StepOp::ShiftedClip { .. }
                            if !of_source && has_host_picture(entry) =>
                        {
                            (&entry.source_id, entry.frame_interpolation)
                        }
                        _ => continue,
                    };
                    if !counted(source_id) {
                        continue;
                    }
                    let reader = if of_source {
                        alpha2_model::NodeId::new(format!("/{}", step.node)).ok()
                    } else {
                        Some(step.node.clone())
                    };
                    reads.push(read(source_id, reader, interpolation));
                }
            }
        }
        reads
    }
}

/// One reader of a source over an export range ([`ActiveIndex::source_reads`]).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceRead {
    /// The source read.
    pub source_id: SourceId,
    /// The clip that reads it or shows the reading composition.
    pub clip_id: alpha2_model::ClipId,
    /// The reading composition step as in [`crate::FrameNeed::reader`]; `None` for the clip.
    pub reader: Option<alpha2_model::NodeId>,
    /// Where on the timeline it may read.
    pub span: TimeRange,
    /// How many pictures it reads for one frame: 2 where it mixes neighboring frames
    /// ([`crate::FrameNeed::following`]).
    pub pictures: usize,
}

fn drawn_generator_effect(entry: &IndexedClip) -> Option<&alpha2_model::ClipEffect> {
    let Some(alpha2_model::Generator::Effect { effect }) = entry.generator.as_deref() else {
        return None;
    };
    let [composition, _] = clip_plans(entry);
    composition
        .is_none_or(|slot| {
            slot.as_ref()
                .as_ref()
                .is_ok_and(crate::CompositionPlan::draws_clip)
        })
        .then_some(effect)
}

fn is_never_visible(visual: &alpha2_model::VisualProperties) -> bool {
    let axis_is_zero = |scale: f32| scale.abs() <= f32::EPSILON;
    matches!(visual.opacity, Animated::Constant { value } if value <= 0.0)
        || matches!(visual.scale, Animated::Constant { value }
            if axis_is_zero(value.x) || axis_is_zero(value.y))
}

fn may_cover(entry: &IndexedClip) -> bool {
    let visual = &entry.visual;
    let whole = matches!(visual.scale, Animated::Constant { value } if value == Vec2::new(1.0, 1.0))
        || !matches!(visual.scale, Animated::Constant { .. });
    let opaque = matches!(visual.opacity, Animated::Constant { value } if value >= 1.0)
        || !matches!(visual.opacity, Animated::Constant { .. });
    whole
        && opaque
        && has_host_picture(entry)
        && !entry.is_matte
        && !entry.motion_blur
        && visual.correction.is_none()
        && entry.composition.is_none()
        && entry.matte.is_none()
        && entry.masks.is_empty()
        && entry.blend_mode == alpha2_model::ClipBlendMode::Normal
        && entry.frame_interpolation.is_hold()
}

fn draws_own_source(entry: &IndexedClip) -> bool {
    let [composition, _] = clip_plans(entry);
    has_host_picture(entry)
        && composition.is_none_or(|slot| {
            slot.as_ref()
                .as_ref()
                .is_ok_and(crate::CompositionPlan::uses_clip)
        })
}

fn has_host_picture(entry: &IndexedClip) -> bool {
    !entry.adjustment && entry.generator.is_none() && entry.source_composition.is_none()
}

/// The compiled compositions `entry` draws: its own, then its composition source's.
fn clip_plans(entry: &IndexedClip) -> [Option<&PlanSlot>; 2] {
    [
        entry
            .composition
            .as_ref()
            .map(|composition| &composition.plan),
        entry.source_composition.as_ref().map(|(_, plan)| plan),
    ]
}

type Plans<'a> = std::collections::HashMap<&'a CompositionId, PlanSlot>;

/// Compiles each used composition once. Together they hold at most [`crate::MAX_PLAN_BYTES`];
/// past that none draws, so the outcome does not depend on compile order.
fn compile_plans<'a>(
    project: &'a Project,
    lookup: &crate::composition::Lookup<'a>,
) -> (Plans<'a>, Plans<'a>, bool) {
    let shown = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .filter_map(|clip| clip.composition.as_ref().map(|reference| &reference.id))
        .collect::<std::collections::HashSet<_>>();
    // The composition sources a clip draws, or a media node may read.
    let sourced = project
        .sources
        .iter()
        .filter_map(|source| source.composition.as_ref())
        .collect::<std::collections::HashSet<_>>();
    let mut budget = crate::composition::PlanBudget::new(crate::MAX_PLAN_BYTES);
    let mut plans = Plans::new();
    let mut source_plans = Plans::new();
    let refused = std::sync::Arc::new(Err(crate::PlanError::TooLarge));
    for composition in &project.compositions {
        // Past the budget nothing draws, so nothing more is compiled.
        if budget.exceeded() {
            if shown.contains(&composition.id) {
                plans.insert(&composition.id, std::sync::Arc::clone(&refused));
            }
            if sourced.contains(&composition.id) {
                source_plans.insert(&composition.id, std::sync::Arc::clone(&refused));
            }
            continue;
        }
        if shown.contains(&composition.id) {
            let plan =
                crate::composition::plan_composition_within(composition, lookup, &mut budget);
            plans.insert(&composition.id, std::sync::Arc::new(plan));
        }
        if sourced.contains(&composition.id) {
            let plan = crate::composition::plan_source_composition_within(
                composition,
                lookup,
                &mut budget,
            );
            source_plans.insert(&composition.id, std::sync::Arc::new(plan));
        }
    }
    if budget.exceeded() {
        for plan in plans.values_mut().chain(source_plans.values_mut()) {
            *plan = std::sync::Arc::clone(&refused);
        }
    }
    (plans, source_plans, budget.exceeded())
}

fn source_composition_of(
    source: &alpha2_model::MediaSource,
    plans: &Plans<'_>,
) -> Option<(CompositionId, PlanSlot)> {
    let id = source.composition.as_ref()?;
    Some((id.clone(), std::sync::Arc::clone(plans.get(id)?)))
}

/// A compiled plan shared by every clip showing its composition, or the reason it cannot draw.
pub(crate) type PlanSlot = std::sync::Arc<Result<crate::CompositionPlan, crate::PlanError>>;

fn deepest_overlap(entries: &[IndexedClip]) -> usize {
    // Half-open intervals: ends (-1) sort before starts (+1) at the same instant.
    let mut edges: Vec<_> = entries
        .iter()
        .flat_map(|entry| {
            [
                (entry.timeline_range.start(), 1_i8),
                (entry.timeline_range.end(), -1),
            ]
        })
        .collect();
    edges.sort_unstable();
    let mut depth = 0_usize;
    let mut deepest = 0;
    for (_, step) in edges {
        depth = depth.saturating_add_signed(isize::from(step));
        deepest = deepest.max(depth);
    }
    deepest
}

#[cfg(test)]
#[path = "index_reuse_tests.rs"]
mod reuse_tests;
