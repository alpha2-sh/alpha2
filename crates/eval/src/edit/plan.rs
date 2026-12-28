//! Checks made before an operation edits, so it skips a cut or refuses with a reason instead of
//! building a document that fails validation.

use super::{SkipReason, split};
use alpha2_model::{Clip, ClipId, ClipReference, ClipTransition, Project, TimelineOwner};
use alpha2_time::TimeRange;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Bound;

pub(super) struct ClipTransitions<'a>(HashMap<&'a ClipId, Vec<&'a ClipTransition>>);

impl<'a> ClipTransitions<'a> {
    pub(super) fn new(project: &'a Project) -> Self {
        let mut of: HashMap<_, Vec<_>> = HashMap::new();
        for transition in project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| &track.transitions)
        {
            for clip in [&transition.from_clip, &transition.to_clip] {
                of.entry(clip).or_default().push(transition);
            }
        }
        Self(of)
    }

    pub(super) fn of(&self, clip: &ClipId) -> &[&'a ClipTransition] {
        self.0.get(clip).map_or(&[], Vec::as_slice)
    }
}

/// Whether `time` lies strictly inside one of `transitions` that is `kept`.
fn inside_transition(
    transitions: &[&ClipTransition],
    time: i64,
    kept: impl Fn(&ClipTransition) -> bool,
) -> bool {
    transitions.iter().any(|transition| {
        transition.timeline_range.start().ticks() < time
            && time < transition.timeline_range.end().ticks()
            && kept(transition)
    })
}

/// Whether `time` lies strictly inside the fade in or fade out of `clip`.
pub(super) fn inside_fade(clip: &Clip, time: i64) -> bool {
    let (start, end) = (
        clip.timeline_range.start().ticks(),
        clip.timeline_range.end().ticks(),
    );
    let (fade_in, fade_out) = (clip.audio.fade_in.ticks(), clip.audio.fade_out.ticks());
    (start < time && time < start.saturating_add(fade_in))
        || (end.saturating_sub(fade_out) < time && time < end)
}

pub(super) struct SplitBoundary {
    pub window_index: usize,
    pub time: i64,
    pub reason: SkipReason,
}

/// The first boundary between the pieces `clip` cut to `windows` is made of that lies strictly
/// inside one of its fades or one of its `transitions` that `kept` keeps.
pub(super) fn split_boundary_problem(
    clip: &Clip,
    transitions: &[&ClipTransition],
    windows: &[(i64, i64)],
    kept: impl Fn(&ClipTransition) -> bool,
) -> Option<SplitBoundary> {
    windows
        .iter()
        .enumerate()
        .find_map(|(window_index, range)| {
            split::piece_ranges(clip, *range)
                .iter()
                .skip(1)
                .find_map(|(time, _)| {
                    let reason = if inside_transition(transitions, *time, &kept) {
                        SkipReason::InTransition
                    } else if inside_fade(clip, *time) {
                        SkipReason::InFade
                    } else {
                        return None;
                    };
                    Some(SplitBoundary {
                        window_index,
                        time: *time,
                        reason,
                    })
                })
        })
}

/// Where a reference to a clip is made from, by the old timeline time it covers.
enum Span {
    /// A clip, cut as its own cuts say.
    Clip(ClipId, TimeRange),
    /// A transition's range.
    Range(TimeRange),
    /// A bus, which covers every time.
    Everything,
}

/// A matte or a `via` binding naming a clip, other than a binding through its own clip.
struct Reference {
    matte: bool,
    span: Span,
}

/// Every matte and `via` reference of `project`, by the clip it names. Walks a copy the caller is about to edit.
fn references(project: &mut Project) -> HashMap<ClipId, Vec<Reference>> {
    let mut found: HashMap<_, Vec<_>> = HashMap::new();
    project.for_each_clip_reference_mut(&mut |owner, kind, clip| {
        let matte = match kind {
            ClipReference::Matte => true,
            ClipReference::Via => false,
            ClipReference::TransitionFrom | ClipReference::TransitionTo => return,
        };
        let span = match owner {
            TimelineOwner::Clip { id, .. } if !matte && id == clip => return,
            TimelineOwner::Clip { id, range, .. } => Span::Clip(id.clone(), range),
            TimelineOwner::Transition { range, .. } => Span::Range(range),
            TimelineOwner::Track { .. } | TimelineOwner::Master | TimelineOwner::Bus { .. } => {
                Span::Everything
            }
        };
        found
            .entry(clip.clone())
            .or_default()
            .push(Reference { matte, span });
    });
    found
}

/// The windows of `range` between `cuts`.
pub(super) fn windows(range: TimeRange, cuts: &BTreeSet<i64>) -> Vec<(i64, i64)> {
    let mut windows = Vec::with_capacity(cuts.len() + 1);
    let mut cursor = range.start().ticks();
    for cut in cuts {
        windows.push((cursor, *cut));
        cursor = *cut;
    }
    windows.push((cursor, range.end().ticks()));
    windows
}

struct Part {
    window_index: usize,
    range: (i64, i64),
}

fn planned_parts(entry: &Planned<'_>, windows: &[(i64, i64)]) -> Vec<Part> {
    windows
        .iter()
        .enumerate()
        .flat_map(|(window_index, range)| {
            split::piece_ranges(entry.clip, *range)
                .into_iter()
                .map(move |range| Part {
                    window_index,
                    range,
                })
        })
        .collect()
}

/// Cuts of `planned` that leave a matte or a `via` binding with no single part to name, or that
/// leave a matte source part unnamed, into `skip`.
fn reference_skips(
    planned: &[Planned<'_>],
    references: &HashMap<ClipId, Vec<Reference>>,
    position: &HashMap<&ClipId, usize>,
    skip: &mut Vec<(usize, i64, SkipReason)>,
) {
    for (index, entry) in planned.iter().enumerate() {
        if entry.cuts.is_empty() {
            continue;
        }
        let shown = windows(entry.clip.timeline_range, &entry.cuts);
        let parts = planned_parts(entry, &shown);
        let mut named = HashSet::new();
        let mut matted = false;
        let mut unskipped = entry.cuts.clone();
        for reference in references.get(&entry.clip.id).into_iter().flatten() {
            let reason = if reference.matte {
                matted = true;
                SkipReason::MatteSource
            } else {
                SkipReason::ReadThrough
            };
            let spans = match &reference.span {
                Span::Clip(id, range) => position.get(id).map_or_else(
                    || vec![(range.start().ticks(), range.end().ticks())],
                    |owner| {
                        let owner = &planned[*owner];
                        planned_parts(owner, &windows(*range, &owner.cuts))
                            .into_iter()
                            .map(|part| part.range)
                            .collect()
                    },
                ),
                Span::Range(range) => vec![(range.start().ticks(), range.end().ticks())],
                Span::Everything => vec![(i64::MIN, i64::MAX)],
            };
            for span in spans {
                let first = parts.partition_point(|part| part.range.1 <= span.0);
                let over = parts[first..].partition_point(|part| part.range.0 < span.1);
                let inside = (Bound::Excluded(span.0), Bound::Excluded(span.1));
                match over {
                    1 => {
                        named.insert(first);
                    }
                    0 if reference.matte => {
                        named.insert(0);
                    }
                    0 => skip.extend(
                        std::mem::take(&mut unskipped)
                            .into_iter()
                            .map(|cut| (index, cut, reason)),
                    ),
                    _ if entry.cuts.range(inside).next().is_none() => {
                        skip.push((index, shown[parts[first].window_index].0, reason));
                    }
                    _ => {
                        while let Some(cut) = unskipped.range(inside).next().copied() {
                            unskipped.remove(&cut);
                            skip.push((index, cut, reason));
                        }
                    }
                }
            }
        }
        // A matte source part no matted clip names would be drawn.
        if matted {
            for (at, part) in parts.iter().enumerate() {
                if !named.contains(&at) {
                    let window = shown[part.window_index];
                    let cut = if part.window_index == 0 {
                        window.1
                    } else {
                        window.0
                    };
                    skip.push((index, cut, SkipReason::MatteSource));
                }
            }
        }
    }
}

/// One target clip of a `split_at` and the cuts it keeps.
pub(super) struct Planned<'a> {
    /// The clip.
    pub clip: &'a Clip,
    /// Cuts strictly inside it, in timeline time.
    pub cuts: BTreeSet<i64>,
}

/// Leaves out every cut of `planned` that would change what a clip shows: inside one of its
/// transitions or fades, making a boundary between loop pieces inside one, or cutting a matte
/// source or a clip read through where its owner is not cut alike. Returns the cuts left out.
pub(super) fn skip_cuts(
    project: &Project,
    edited: &mut Project,
    planned: &mut [Planned<'_>],
) -> Vec<(usize, i64, SkipReason)> {
    let mut skipped = Vec::new();
    let transitions = ClipTransitions::new(project);
    for (index, entry) in planned.iter_mut().enumerate() {
        entry.cuts.retain(|cut| {
            let reason = if inside_transition(transitions.of(&entry.clip.id), *cut, |_| true) {
                SkipReason::InTransition
            } else if inside_fade(entry.clip, *cut) {
                SkipReason::InFade
            } else {
                return true;
            };
            skipped.push((index, *cut, reason));
            false
        });
    }
    let references = references(edited);
    let position = planned
        .iter()
        .enumerate()
        .map(|(index, entry)| (&entry.clip.id, index))
        .collect::<HashMap<_, _>>();
    loop {
        let mut skip: Vec<(usize, i64, SkipReason)> = Vec::new();
        for (index, entry) in planned.iter().enumerate() {
            let windows = windows(entry.clip.timeline_range, &entry.cuts);
            let own = transitions.of(&entry.clip.id);
            if let Some(problem) = split_boundary_problem(entry.clip, own, &windows, |_| true) {
                skip.push((index, windows[problem.window_index].0, problem.reason));
            }
        }
        reference_skips(planned, &references, &position, &mut skip);
        let mut changed = false;
        for (index, cut, reason) in skip {
            if planned[index].cuts.remove(&cut) {
                skipped.push((index, cut, reason));
                changed = true;
            }
        }
        if !changed {
            return skipped;
        }
    }
}
