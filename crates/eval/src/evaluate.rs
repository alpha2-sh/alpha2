use crate::{
    ActiveCaption, ActiveClip, ActiveComposition, ActiveEffect, ActiveIndex, ActiveTransition,
    EvalError, FrameDesc, FrameNeed, IndexedClip, IndexedTransition, collect_active,
    map_source_time, sample_visual,
};
use alpha2_model::{Project, TrackKind};
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND, TimeRange};
use std::collections::{HashMap, HashSet};

/// Evaluates visual and audio clip descriptions at one timeline timestamp.
///
/// The result borrows identities and effects from `index`. Vectors are sized exactly, so an
/// evaluation allocates one scratch list plus one list per non-empty field.
///
/// # Errors
/// Returns an error for mismatched indexes or unrepresentable retiming.
pub fn evaluate<'a>(
    project: &'a Project,
    index: &'a ActiveIndex,
    time: MediaTime,
) -> Result<FrameDesc<'a>, EvalError> {
    ensure_index_matches(project, index)?;
    let context = crate::SampleContext::timeline(project, &index.data);
    let aspect = f64::from(project.settings.width) / f64::from(project.settings.height.max(1));
    // No instant has more clips active than the index's deepest overlap.
    let mut active = Vec::with_capacity(index.max_active);
    if let Some(root) = index.root {
        collect_active(&index.nodes, root, time, &mut active);
    }
    let frame_rate = project.settings.frame_rate;
    let mut transitions =
        Vec::with_capacity(transitions_at(&index.transitions, &active, time).count());
    transitions.extend(
        transitions_at(&index.transitions, &active, time).map(|transition| {
            let linear_progress = centred_progress(transition.timeline_range, frame_rate, time);
            // Transition shaders are defined on 0..=1; clamp overshooting curves.
            #[allow(clippy::cast_possible_truncation)]
            let progress = transition.easing.apply(linear_progress).clamp(0.0, 1.0) as f32;
            ActiveTransition {
                from_clip: &transition.from_clip,
                to_clip: &transition.to_clip,
                effect: ActiveEffect::new(&transition.effect, time, context),
                progress,
            }
        }),
    );
    active.sort_unstable_by_key(|entry| (entry.track_order, entry.clip_order));

    let visual_count = active
        .iter()
        .filter(|entry| entry.track_kind == TrackKind::Video)
        .count();
    let audio_count = active
        .iter()
        .filter(|entry| entry.track_kind == TrackKind::Audio)
        .count();
    // A caption lies over the clips of the tracks before it.
    let mut captions = index
        .captions
        .iter()
        .filter_map(|track| {
            let cues = &track.cues;
            // Cues are ordered and disjoint, so only the last one starting at or before `time` can
            // be active.
            let candidate = cues.partition_point(|cue| cue.timeline_range.start() <= time);
            let cue = &cues[candidate.checked_sub(1)?];
            cue.timeline_range.contains(time).then(|| ActiveCaption {
                track_id: &track.track_id,
                text: &cue.text,
                local_time: MediaTime(time.ticks() - cue.timeline_range.start().ticks()),
                style: track.style_of(cue),
                layers_below: active
                    .iter()
                    .filter(|entry| {
                        entry.track_kind == TrackKind::Video
                            && entry.track_order < track.track_order
                    })
                    .count(),
            })
        })
        .collect();
    let mut visual = Vec::with_capacity(visual_count);
    let mut audio = Vec::with_capacity(audio_count);
    for entry in active {
        let item = active_clip(entry, project.settings.frame_rate, time, aspect, &context)?;
        match entry.track_kind {
            TrackKind::Video => visual.push(item),
            TrackKind::Audio => audio.push(item),
            _ => {}
        }
    }
    let shutter = crate::FrameShutter::new(project.settings.shutter, frame_rate);
    Visibility {
        shutter: &shutter,
        time,
        canvas: (project.settings.width, project.settings.height),
        opaque_sources: &index.opaque_sources,
    }
    .mark(&mut visual, &mut transitions, &mut captions);
    Ok(FrameDesc {
        time,
        background: Some(project.settings.background),
        blend_space: project.settings.blend_space,
        canvas: Some((project.settings.width, project.settings.height)),
        visual,
        audio,
        transitions,
        captions,
        shutter: Some(shutter),
    })
}

fn transitions_at<'a>(
    transitions: &'a [IndexedTransition],
    active_by_start: &[&IndexedClip],
    time: MediaTime,
) -> impl Iterator<Item = &'a IndexedTransition> {
    active_by_start
        .chunk_by(|one, next| starting_place(one) == starting_place(next))
        .filter(|_| !transitions.is_empty())
        .flat_map(move |started_together| {
            let place = starting_place(started_together[0]);
            let first = transitions.partition_point(|transition| {
                (transition.timeline_range.start(), transition.track_order) < place
            });
            transitions[first..]
                .iter()
                .take_while(move |transition| {
                    (transition.timeline_range.start(), transition.track_order) == place
                })
                .filter(move |transition| transition.timeline_range.contains(time))
        })
}

fn starting_place(clip: &IndexedClip) -> (MediaTime, usize) {
    (clip.timeline_range.start(), clip.track_order)
}

struct Visibility<'a> {
    shutter: &'a crate::FrameShutter,
    time: MediaTime,
    canvas: (u32, u32),
    opaque_sources: &'a HashMap<alpha2_media::SourceId, crate::OpaqueSource>,
}

impl Visibility<'_> {
    fn is_visible(&self, clip: &ActiveClip<'_>) -> bool {
        let aspect = f64::from(self.canvas.0) / f64::from(self.canvas.1.max(1));
        clip.visual.is_some_and(|visual| visual.is_visible())
            || clip.motion.is_some_and(|properties| {
                crate::shutter::is_visible_at_any_sample(
                    properties,
                    self.shutter,
                    self.time,
                    aspect,
                    &clip.data,
                )
            })
    }

    fn covers(&self, clip: &ActiveClip<'_>) -> bool {
        let identity = |visual: crate::EvaluatedVisual| {
            visual
                == crate::EvaluatedVisual {
                    position: alpha2_model::Vec2::new(0.5, 0.5),
                    anchor: alpha2_model::Vec2::new(0.5, 0.5),
                    scale: alpha2_model::Vec2::new(1.0, 1.0),
                    rotation_degrees: 0.0,
                    opacity: 1.0,
                }
        };
        clip.visual.is_some_and(identity)
            && clip.motion.is_none()
            && clip.composition.is_none()
            && clip.correction.is_none()
            && clip.matte.is_none()
            && clip.masks.is_empty()
            && clip.blend_mode == alpha2_model::ClipBlendMode::Normal
            && clip.frame_interpolation.is_hold()
            && (clip
                .generator
                .is_some_and(alpha2_model::Generator::is_opaque_fill)
                || clip.has_host_picture()
                    && self
                        .opaque_sources
                        .get(clip.source_id)
                        .is_some_and(|source| source.fills(self.canvas)))
    }

    fn mark(
        &self,
        visual: &mut [ActiveClip<'_>],
        transitions: &mut Vec<ActiveTransition<'_>>,
        captions: &mut Vec<ActiveCaption<'_>>,
    ) {
        let mixed = transitions
            .iter()
            .flat_map(|transition| [transition.from_clip, transition.to_clip])
            .collect::<HashSet<_>>();
        let covers = |clip: &ActiveClip<'_>| {
            !clip.is_matte && !mixed.contains(clip.clip_id) && self.covers(clip)
        };
        let cover = visual.iter().rposition(covers);
        let filled = visual
            .iter()
            .rposition(|clip| clip.generator.is_some() && covers(clip))
            .unwrap_or(0);
        let hidden = cover.unwrap_or(0);
        let mut hides = false;
        let mut mattes = HashMap::new();
        for (position, clip) in visual.iter_mut().enumerate() {
            if clip.is_matte {
                mattes.insert(clip.clip_id, position);
                continue;
            }
            let shown = mixed.contains(clip.clip_id) || self.is_visible(clip);
            clip.shown = shown;
            clip.covered = position < filled;
            clip.drawn = shown && position >= hidden;
            hides |= shown && position < hidden;
        }
        if !mattes.is_empty() {
            mark_mattes(
                visual,
                &mattes,
                |clip| clip.drawn,
                |matte| matte.drawn = true,
            );
            mark_mattes(
                visual,
                &mattes,
                |clip| clip.shown,
                |matte| {
                    matte.shown = true;
                    matte.covered = true;
                },
            );
            mark_mattes(
                visual,
                &mattes,
                |clip| clip.shown && !clip.covered,
                |matte| matte.covered = false,
            );
        }
        if let Some(cover) = cover {
            let under = visual[..cover]
                .iter()
                .filter(|clip| !clip.drawn)
                .map(|clip| clip.clip_id)
                .collect::<HashSet<_>>();
            transitions.retain(|transition| {
                !(under.contains(transition.from_clip) && under.contains(transition.to_clip))
            });
            let captioned = captions.len();
            captions.retain(|caption| caption.layers_below > cover);
            hides |= captions.len() < captioned;
            visual[cover].covers = hides && visual[cover].has_host_picture();
        }
    }
}

fn mark_mattes(
    visual: &mut [ActiveClip<'_>],
    mattes: &HashMap<&alpha2_model::ClipId, usize>,
    user: impl Fn(&ActiveClip<'_>) -> bool,
    mark: impl Fn(&mut ActiveClip<'_>),
) {
    let mut unmarked = mattes.clone();
    let mut named = visual
        .iter()
        .filter(|clip| !clip.is_matte && user(clip))
        .filter_map(|clip| clip.matte)
        .collect::<Vec<_>>();
    while let Some(matte) = named.pop() {
        let Some(position) = unmarked.remove(&matte.source) else {
            continue;
        };
        mark(&mut visual[position]);
        named.extend(visual[position].matte);
    }
}

fn active_clip<'a>(
    entry: &'a crate::IndexedClip,
    rate: alpha2_time::FrameRate,
    time: MediaTime,
    aspect: f64,
    context: &crate::SampleContext<'a>,
) -> Result<ActiveClip<'a>, EvalError> {
    let source_time = map_source_time(
        entry.timeline_range,
        entry.source_range,
        &entry.time_map,
        crate::Mirror::frame(rate),
        time,
    )
    .ok_or_else(|| EvalError::UnmappableClip {
        clip: entry.clip_id.clone(),
    })?;
    Ok(ActiveClip {
        clip_id: &entry.clip_id,
        source_id: &entry.source_id,
        track_id: &entry.track_id,
        source_time,
        visual: (entry.track_kind == TrackKind::Video)
            .then(|| sample_visual(&entry.visual, time, aspect, context)),
        motion: (entry.track_kind == TrackKind::Video && entry.motion_blur)
            .then_some(&entry.visual),
        composition: active_composition(entry, rate, time)?.map(|plan| plan.with_data(*context)),
        blend_mode: entry.blend_mode,
        cache: entry.cache,
        frame_interpolation: entry.frame_interpolation,
        masks: &entry.masks,
        matte: entry.matte.as_ref(),
        is_matte: entry.is_matte,
        drawn: false,
        shown: false,
        covered: false,
        covers: false,
        adjustment: entry.adjustment,
        generator: entry.generator.as_deref(),
        plan: entry.plan.as_deref(),
        source_composition: active_source_composition(entry, source_time)?
            .map(|plan| plan.with_data(*context)),
        data: *context,
        correction: (entry.track_kind == TrackKind::Video && !entry.adjustment)
            .then(|| {
                crate::data::clip_correction(
                    &entry.visual,
                    (entry.timeline_range, entry.source_range, &entry.time_map),
                    time,
                    context,
                )
            })
            .flatten(),
    })
}

fn active_source_composition(
    entry: &crate::IndexedClip,
    source_time: MediaTime,
) -> Result<Option<ActiveComposition<'_>>, EvalError> {
    entry
        .source_composition
        .as_ref()
        .filter(|_| entry.track_kind == TrackKind::Video)
        .map(|(id, plan)| {
            plan.as_ref()
                .as_ref()
                .map(|plan| ActiveComposition::new(plan, source_time))
                .map_err(|reason| EvalError::IncompleteComposition {
                    clip: entry.clip_id.clone(),
                    composition: id.clone(),
                    reason: reason.clone(),
                })
        })
        .transpose()
}

fn active_composition(
    entry: &crate::IndexedClip,
    rate: alpha2_time::FrameRate,
    time: MediaTime,
) -> Result<Option<ActiveComposition<'_>>, EvalError> {
    let Some(indexed) = entry
        .composition
        .as_ref()
        .filter(|_| entry.track_kind == TrackKind::Video)
    else {
        return Ok(None);
    };
    let plan =
        indexed
            .plan
            .as_ref()
            .as_ref()
            .map_err(|reason| EvalError::IncompleteComposition {
                clip: entry.clip_id.clone(),
                composition: indexed.reference.id.clone(),
                reason: reason.clone(),
            })?;
    let local = indexed
        .reference
        .local_time(entry.timeline_range.start(), time)
        .ok_or_else(|| EvalError::UnmappableClip {
            clip: entry.clip_id.clone(),
        })?;
    let shown_by = crate::composition::ShowingClip {
        timeline_range: entry.timeline_range,
        source_range: entry.source_range,
        time_map: &entry.time_map,
        rate,
        scale: indexed.reference.scale,
        timeline_time: time,
    };
    Ok(Some(ActiveComposition::new(plan, local).shown_by(shown_by)))
}

/// A transition's linear progress, `clamp((t - start + F/2) / D, 0, 1)`.
///
/// `F` is one project frame and `D` the duration. Sampling at frame centres makes frame `i` of
/// `N` show `(i + 0.5) / N`, so every frame mixes both clips and reversed playback shows `1 - p`.
fn centred_progress(range: TimeRange, frame_rate: FrameRate, time: MediaTime) -> f64 {
    let elapsed = i128::from(time.ticks()) - i128::from(range.start().ticks());
    let duration = i128::from(range.end().ticks()) - i128::from(range.start().ticks());
    // F / 2 = TICKS_PER_SECOND * den / (2 * num); scale by 2 * num to stay exact until the division.
    let num = i128::from(frame_rate.numerator());
    let den = i128::from(frame_rate.denominator());
    let numerator = 2 * num * elapsed + i128::from(TICKS_PER_SECOND) * den;
    let denominator = 2 * num * duration;
    #[allow(clippy::cast_precision_loss)]
    let progress = (numerator as f64 / denominator as f64).clamp(0.0, 1.0);
    progress
}

/// Describes all source frames needed at a timestamp.
///
/// The list is in evaluation order with no duplicate `(source, timestamp)` pairs. Generated
/// sources and audio clips need no frames. A visual clip needs its own source only when it draws
/// it ([`ActiveClip::needs_source`]) plus every source its composition reads, and its own source
/// once more per step that draws the clip at another time inside the clip
/// ([`ActiveComposition::shifted_clips`]), each with the step as its reader. A clip that is not
/// drawn ([`ActiveClip::drawn`]) needs none.
///
/// # Errors
///
/// Returns any error emitted by [`evaluate`].
pub fn frame_needs(
    project: &Project,
    index: &ActiveIndex,
    time: MediaTime,
) -> Result<Vec<FrameNeed>, EvalError> {
    let frame = evaluate(project, index, time)?;
    let mut needs = Needs {
        reductions: index.source_reductions(project),
        list: Vec::new(),
        hashed: std::collections::HashMap::new(),
    };
    for item in frame.visual.iter().filter(|item| item.drawn) {
        let mixes = !item.frame_interpolation.is_hold();
        if item.needs_source() {
            needs.ask(
                item.clip_id,
                item.source_id,
                item.source_time,
                mixes,
                || None,
            );
            if item.covers {
                needs.mark_cover(item.source_id, item.source_time);
            }
        }
        let plans = item
            .composition
            .iter()
            .map(|composition| (composition, false))
            .chain(
                item.source_composition
                    .iter()
                    .map(|composition| (composition, true)),
            );
        for (composition, of_source) in plans {
            let steps = &composition.plan().steps;
            for (step, source_id, time, interpolation) in composition.media() {
                let node = &steps[step].node;
                // Prefix source-composition steps with `/`, which no own-composition path starts with.
                needs.ask(
                    item.clip_id,
                    source_id,
                    time,
                    !interpolation.is_hold(),
                    || {
                        if of_source {
                            alpha2_model::NodeId::new(format!("/{node}")).ok()
                        } else {
                            Some(node.clone())
                        }
                    },
                );
            }
        }
        for composition in item.composition.iter().filter(|_| item.has_host_picture()) {
            for (step, time) in composition.shifted_clips() {
                if let Some(time) = time {
                    needs.ask(item.clip_id, item.source_id, time, mixes, || {
                        Some(composition.plan().steps[step].node.clone())
                    });
                }
            }
        }
    }
    Ok(needs.list)
}

/// Needs deduplicated by linear scan before switching to a hash set. Frames usually need only a
/// few sources, but a composition may read tens of thousands.
pub(crate) const SCANNED_NEEDS: usize = 32;

#[cfg(test)]
thread_local! {
    /// Comparisons made by [`Needs::ask`] on this thread, a hash lookup counting one.
    pub(crate) static COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct Needs<'a> {
    reductions: &'a crate::SourceReductions,
    list: Vec<FrameNeed>,
    /// Positions in `list` of the needs past the first [`SCANNED_NEEDS`], borrowing IDs so
    /// lookups clone nothing.
    hashed: HashMap<(&'a alpha2_media::SourceId, MediaTime), usize>,
}

impl<'a> Needs<'a> {
    /// Records `source_id` at `media_time` unless already recorded. `reader` runs only for a new
    /// need.
    fn ask(
        &mut self,
        clip_id: &alpha2_model::ClipId,
        source_id: &'a alpha2_media::SourceId,
        media_time: MediaTime,
        following: bool,
        reader: impl FnOnce() -> Option<alpha2_model::NodeId>,
    ) {
        if let Some(position) = self.position(source_id, media_time) {
            if following {
                self.list[position].following = true;
            }
            return;
        }
        if self.list.len() >= SCANNED_NEEDS {
            self.hashed.insert((source_id, media_time), self.list.len());
        }
        self.list.push(FrameNeed {
            clip_id: clip_id.clone(),
            reader: reader(),
            source_id: source_id.clone(),
            media_time,
            following,
            reduction: self.reductions.of(source_id),
            covers: false,
        });
    }

    fn mark_cover(&mut self, source_id: &alpha2_media::SourceId, media_time: MediaTime) {
        if let Some(position) = self.position(source_id, media_time) {
            self.list[position].covers = true;
        }
    }

    fn position(&self, source_id: &alpha2_media::SourceId, media_time: MediaTime) -> Option<usize> {
        let scanned = &self.list[..self.list.len().min(SCANNED_NEEDS)];
        #[cfg(test)]
        COMPARED.with(|compared| {
            let hashed = usize::from(self.list.len() > SCANNED_NEEDS);
            compared.set(compared.get() + scanned.len() + hashed);
        });
        scanned
            .iter()
            .position(|need| need.media_time == media_time && need.source_id == *source_id)
            .or_else(|| {
                (self.list.len() > SCANNED_NEEDS)
                    .then(|| self.hashed.get(&(source_id, media_time)).copied())
                    .flatten()
            })
    }
}

pub(crate) fn ensure_index_matches(
    project: &Project,
    index: &ActiveIndex,
) -> Result<(), EvalError> {
    if project.id == index.project_id {
        Ok(())
    } else {
        Err(EvalError::IndexProjectMismatch {
            index_project: index.project_id.clone(),
            evaluated_project: project.id.clone(),
        })
    }
}

#[cfg(test)]
#[path = "evaluate_tests.rs"]
mod tests;
