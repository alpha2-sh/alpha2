//! Non-fatal diagnostics: what a valid project probably does not mean to do.
//!
//! [`Project::lint`] never refuses a project. Checks are conservative: every reported issue
//! is certain, and a missed one is not an error.

use crate::animation::{Keyed, Placed, visit_keyed, visit_keyed_point};
use crate::{
    Animated, AnimatedPoint, ClipId, CompositionId, Extrapolation, Generator, MediaKind, NodeId,
    Paint, Project, ShapeGeometry, ShapeItem, TrackId, TrackKind,
};
use alpha2_media::SourceId;
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND, TimeRange};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// Something in a project that is valid but probably not meant.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum LintIssue {
    /// A keyframe that no shown time depends on, checked in the owner's own time (timeline,
    /// composition, or picture time).
    UnreachedKeyframe {
        /// What the keyframe animates.
        owner: LintOwner,
        /// The animated property as a path, such as `visual.opacity`, `masks[0].feather`,
        /// `effect.params.radius` or `items[0].transform.opacity`.
        property: String,
        /// The keyframe's time.
        time: MediaTime,
    },
    /// A clip wholly covered for its whole time by an opaque full-frame clip on a later track.
    /// Matte clips are never reported, since they are never composited.
    HiddenClip {
        /// The covered clip.
        clip: ClipId,
        /// The clip that covers it.
        by: ClipId,
    },
    /// A transition no project frame shows as a mix: shorter than a frame, or about a frame long
    /// and starting between frames.
    ShortTransition {
        /// Its track.
        track: TrackId,
        /// Its first clip.
        from_clip: ClipId,
        /// Its second clip.
        to_clip: ClipId,
    },
    /// A boundary that is not where a project frame starts, so the change shows at the next
    /// frame. A frame starts at its exact start rounded down to a tick. Clips of audio tracks
    /// start and end on any tick and are left out.
    OffFrameBoundary {
        /// Whose boundary.
        owner: LintOwner,
        /// Which end.
        edge: LintEdge,
        /// The boundary's time.
        time: MediaTime,
    },
    /// A source no render reads: no clip shows it and no `media` node of a shown composition
    /// reads it.
    UnusedSource {
        /// The source.
        source: SourceId,
    },
    /// A high-dynamic-range source in a project whose color pipeline refuses HDR, so rendering
    /// it fails.
    HdrSource {
        /// The source.
        source: SourceId,
    },
    /// A path's subpath without vertices, which draws nothing.
    EmptySubpath {
        /// The shapes generator.
        owner: ShapeLintOwner,
        /// The empty subpath, like `items[0].path.subpaths[1]` or, in a layout,
        /// `root.children[0].shape.items[0].path.subpaths[1]`.
        at: String,
    },
    /// A fill or stroke with no geometry before it in its group, which paints nothing.
    PaintWithoutGeometry {
        /// The shapes generator.
        owner: ShapeLintOwner,
        /// The paint item, like `items[1].items[0]`.
        at: String,
    },
    /// A caption style no cue names and no cue's speaker matches.
    UnusedCaptionStyle {
        /// The caption track.
        track: TrackId,
        /// The style's name.
        style: String,
    },
    /// A source-anchored data set made from other media: its `made_from` differs from its
    /// source's current fingerprint ([`Project::stale_data`], where the host compares), or one of
    /// its times is past the duration its source's fingerprint records ([`Project::lint`]).
    StaleData {
        /// The data set.
        data: crate::DataSetId,
        /// Its source.
        source: SourceId,
    },
    /// A clip whose composition reads one host-supplied video at more than four other times
    /// through time offset nodes. Each such read keeps a decoder of its own.
    ManyShiftedReads {
        /// The clip.
        clip: ClipId,
        /// The video read.
        source: SourceId,
        /// The reads at other times.
        count: u64,
    },
    /// A text animator that sets no property, which changes nothing.
    EmptyTextAnimator {
        /// What holds the text.
        owner: LintOwner,
        /// The animator, like `style.animators[0]` or, in a layout,
        /// `root.children[1].text_animators[0]`.
        at: String,
    },
    /// A clip or a composition `transform` node marked `motion_blur` whose position, scale,
    /// rotation and opacity are all constants, so nothing is averaged and the flag changes
    /// nothing.
    MotionBlurWithoutMotion {
        /// The clip or the node.
        owner: LintOwner,
    },
    /// A clip of a video track on the timeline for less than one project frame, which at most one
    /// frame shows.
    SubFrameClip {
        /// The clip.
        clip: ClipId,
    },
    /// A highlight over a text with no timed run, which draws nothing.
    HighlightWithoutTimedRuns {
        /// What holds the text: a text generator, or a caption track none of whose cues has a
        /// timed run.
        owner: LintOwner,
        /// The highlight, like `style.highlight` or `styles.loud.highlight`.
        at: String,
    },
}

fn never_moves(visual: &crate::VisualProperties) -> bool {
    matches!(visual.position, AnimatedPoint::Constant { .. })
        && matches!(visual.scale, Animated::Constant { .. })
        && matches!(visual.rotation_degrees, Animated::Constant { .. })
        && matches!(visual.opacity, Animated::Constant { .. })
}

/// The shapes or layout generator a shape [`LintIssue`] is about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ShapeLintOwner {
    /// A generated source's.
    Source {
        /// The source.
        source: SourceId,
    },
    /// A composition's generator node's.
    Node {
        /// The composition.
        composition: CompositionId,
        /// The node.
        node: NodeId,
    },
}

/// What a [`LintIssue`] is about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum LintOwner {
    /// A clip.
    Clip {
        /// The clip.
        clip: ClipId,
    },
    /// A transition.
    Transition {
        /// Its track.
        track: TrackId,
        /// Its first clip.
        from_clip: ClipId,
        /// Its second clip.
        to_clip: ClipId,
    },
    /// A caption cue.
    Cue {
        /// Its caption track.
        track: TrackId,
        /// Its position among the track's cues.
        index: usize,
    },
    /// A composition's node, whose settings are keyed in composition time.
    CompositionNode {
        /// The composition.
        composition: CompositionId,
        /// The node.
        node: NodeId,
    },
    /// A generated source, whose shapes or layout tree is keyed in picture time.
    Source {
        /// The source.
        source: SourceId,
    },
    /// A caption track, whose style's animators are keyed in each cue's time from its start.
    CaptionTrack {
        /// The track.
        track: TrackId,
    },
    /// A timed run of a caption cue, whose times are from the cue's start.
    CueRun {
        /// Its caption track.
        track: TrackId,
        /// Its cue's position among the track's cues.
        cue: usize,
        /// Its position among the cue's runs.
        run: usize,
    },
}

/// The end of a range a [`LintIssue`] is about.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LintEdge {
    /// The start.
    Start,
    /// The end.
    End,
}

struct Issues {
    kept: Vec<LintIssue>,
    dropped: usize,
    room: usize,
}

impl Issues {
    fn push(&mut self, make: impl FnOnce() -> LintIssue) {
        if self.kept.len() < self.room {
            self.kept.push(make());
        } else {
            self.dropped += 1;
        }
    }
}

impl Project {
    /// [`LintIssue::StaleData`] for each source-anchored data set with a `made_from` that
    /// `is_stale` judges different from its source's current fingerprint, in data order.
    /// Hosts pass their fingerprint comparison; the model holds no current fingerprints.
    #[must_use]
    pub fn stale_data(
        &self,
        mut is_stale: impl FnMut(&SourceId, &crate::MediaFingerprint) -> bool,
    ) -> Vec<LintIssue> {
        self.data
            .iter()
            .filter_map(|set| {
                let source = set.anchor.source()?;
                let made_from = set.made_from.as_ref()?;
                is_stale(source, made_from).then(|| LintIssue::StaleData {
                    data: set.id.clone(),
                    source: source.clone(),
                })
            })
            .collect()
    }

    /// Diagnostics that do not stop the project rendering, in a fixed order: unused sources,
    /// shapes generators (sources', then composition nodes'), HDR sources, each track's clips,
    /// transitions and cues, transform nodes marked for motion blur, composition nodes, then
    /// generated sources' trees.
    #[must_use]
    pub fn lint(&self) -> Vec<LintIssue> {
        self.lint_within(usize::MAX).0
    }

    pub(crate) fn lint_within(&self, room: usize) -> (Vec<LintIssue>, usize) {
        let mut issues = Issues {
            kept: Vec::new(),
            dropped: 0,
            room,
        };
        self.lint_unused_sources(&mut issues);
        self.lint_shapes(&mut issues);
        let refused = self.settings.color.hdr == crate::HdrSources::Reject;
        for source in self.hdr_sources().into_iter().filter(|_| refused) {
            issues.push(|| LintIssue::HdrSource {
                source: source.clone(),
            });
        }
        let mattes = self
            .timeline
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter_map(|clip| clip.matte.as_ref().map(|matte| &matte.source))
            .collect::<HashSet<_>>();
        let grid = FrameGrid::new(self);
        let covers = self.covering_clips(&mattes);
        let mut shifted_reads = ManyReads::of(self);
        for (order, track) in self.timeline.tracks.iter().enumerate() {
            for clip in &track.clips {
                shifted_reads.lint(clip, &mut issues);
                let owner = LintOwner::Clip {
                    clip: clip.id.clone(),
                };
                if track.kind == TrackKind::Video {
                    grid.check(&owner, clip.timeline_range, &mut issues);
                    if grid.shorter_than_a_frame(clip.timeline_range) {
                        issues.push(|| LintIssue::SubFrameClip {
                            clip: clip.id.clone(),
                        });
                    }
                }
                let shown = [span(clip.timeline_range)];
                let sampled = widened(&shown, self.settings.shutter_reach(clip.motion_blur));
                let mut keyframes = Keyframes {
                    owner: &owner,
                    shown: &shown,
                    issues: &mut issues,
                };
                keyframes.check_clip(clip, &sampled);
                if track.kind == TrackKind::Video
                    && !mattes.contains(&clip.id)
                    && let Some(by) = covers.over(order, clip.timeline_range)
                {
                    issues.push(|| LintIssue::HiddenClip {
                        clip: clip.id.clone(),
                        by: by.clone(),
                    });
                }
                if clip.motion_blur && never_moves(&clip.visual) {
                    issues.push(|| LintIssue::MotionBlurWithoutMotion { owner });
                }
            }
            for transition in &track.transitions {
                let owner = LintOwner::Transition {
                    track: track.id.clone(),
                    from_clip: transition.from_clip.clone(),
                    to_clip: transition.to_clip.clone(),
                };
                if !grid.shows_mixed(transition.timeline_range) {
                    issues.push(|| LintIssue::ShortTransition {
                        track: track.id.clone(),
                        from_clip: transition.from_clip.clone(),
                        to_clip: transition.to_clip.clone(),
                    });
                }
                grid.check(&owner, transition.timeline_range, &mut issues);
                let mut keyframes = Keyframes {
                    owner: &owner,
                    shown: &[span(transition.timeline_range)],
                    issues: &mut issues,
                };
                for (name, value) in &transition.effect.params {
                    keyframes.check(&format!("effect.params.{name}"), value);
                }
            }
            lint_cues(&grid, track, &mut issues);
            if let Some(captions) = &track.captions {
                lint_caption_animators(self, &track.id, captions, &mut issues);
            }
        }
        self.lint_marked_nodes_without_motion(&mut issues);
        self.lint_keyframes_in_other_times(&mut issues);
        self.lint_text_animators(&mut issues);
        self.lint_data_past_its_source(&mut issues);
        (issues.kept, issues.dropped)
    }

    fn lint_unused_sources(&self, issues: &mut Issues) {
        let used = self
            .used_sources()
            .into_iter()
            .map(|source| &source.id)
            .collect::<HashSet<_>>();
        for source in &self.sources {
            if !used.contains(&source.id) {
                issues.push(|| LintIssue::UnusedSource {
                    source: source.id.clone(),
                });
            }
        }
    }

    fn lint_marked_nodes_without_motion(&self, issues: &mut Issues) {
        for composition in &self.compositions {
            for node in &composition.nodes {
                if let crate::NodeOp::Transform {
                    transform,
                    motion_blur: true,
                    ..
                } = &node.op
                    && never_moves(transform)
                {
                    issues.push(|| LintIssue::MotionBlurWithoutMotion {
                        owner: LintOwner::CompositionNode {
                            composition: composition.id.clone(),
                            node: node.id.clone(),
                        },
                    });
                }
            }
        }
    }

    /// Every source-anchored data set with a time past its source's recorded duration.
    fn lint_data_past_its_source(&self, issues: &mut Issues) {
        let durations = self
            .sources
            .iter()
            .filter_map(|source| Some((&source.id, source.fingerprint.as_ref()?.duration_ticks?)))
            .collect::<HashMap<_, _>>();
        for set in &self.data {
            let Some(source) = set.anchor.source() else {
                continue;
            };
            let duration = durations.get(source).copied();
            if let (Some(duration), Some(last)) = (duration, set.last_time())
                && last > duration
            {
                issues.push(|| LintIssue::StaleData {
                    data: set.id.clone(),
                    source: source.clone(),
                });
            }
        }
    }

    /// Every text animator that sets nothing, in text generators and layout text nodes.
    fn lint_text_animators(&self, issues: &mut Issues) {
        let lint = |owner: &LintOwner, generator: &Generator, at: &str, issues: &mut Issues| {
            match generator {
                Generator::Text { text, style } => {
                    empty_animators(
                        owner,
                        &style.animators,
                        &format!("{at}style.animators"),
                        issues,
                    );
                    if style.highlight.is_some() && text.runs().iter().all(|run| run.time.is_none())
                    {
                        issues.push(|| LintIssue::HighlightWithoutTimedRuns {
                            owner: owner.clone(),
                            at: format!("{at}style.highlight"),
                        });
                    }
                }
                Generator::Layout { root } => root.walk(|path, node| {
                    empty_animators(
                        owner,
                        &node.text_animators,
                        &format!("{at}{path}.text_animators"),
                        issues,
                    );
                }),
                Generator::Fill { .. } | Generator::Shapes { .. } | Generator::Effect { .. } => {}
            }
        };
        for source in &self.sources {
            if let Some(generator) = &source.generator {
                let owner = LintOwner::Source {
                    source: source.id.clone(),
                };
                lint(&owner, generator, "", issues);
            }
        }
        for composition in &self.compositions {
            for node in &composition.nodes {
                if let crate::NodeOp::Generator { generator, .. } = &node.op {
                    let owner = LintOwner::CompositionNode {
                        composition: composition.id.clone(),
                        node: node.id.clone(),
                    };
                    lint(&owner, generator, "generator.", issues);
                }
            }
        }
    }

    /// Unreached keyframes in the other two time bases: composition nodes' settings in
    /// composition time and generated sources' trees in picture time. Compositions or sources
    /// that no clip shows, or whose shown times cannot be bounded, are skipped.
    fn lint_keyframes_in_other_times(&self, issues: &mut Issues) {
        let shown = Shown::of(self);
        for composition in &self.compositions {
            let Some(spans) = shown.compositions.get(&composition.id) else {
                continue;
            };
            let shifts = crate::time_offset::shift_spans(composition);
            for (position, node) in composition.nodes.iter().enumerate() {
                let owner = LintOwner::CompositionNode {
                    composition: composition.id.clone(),
                    node: node.id.clone(),
                };
                let blurred = matches!(
                    node.op,
                    crate::NodeOp::Transform {
                        motion_blur: true,
                        ..
                    }
                );
                let (before, after) = self.settings.shutter_reach(blurred);
                let shift = shifts.as_ref().map_or((0, 0), |shifts| shifts[position]);
                let shifted = (shifts.is_some() || blurred).then(|| {
                    widened(
                        spans,
                        (
                            shift.0.saturating_add(before),
                            shift.1.saturating_add(after),
                        ),
                    )
                });
                let mut keyframes = Keyframes {
                    owner: &owner,
                    shown: shifted.as_deref().unwrap_or(spans),
                    issues,
                };
                node_keyed(&node.op, &mut |property, keyed| {
                    if let Keyed::Times(times, before, after) = keyed {
                        keyframes.check_times(property, times, before, after);
                    }
                });
            }
        }
        for source in &self.sources {
            let Some(spans) = shown.sources.get(&source.id) else {
                continue;
            };
            let owner = LintOwner::Source {
                source: source.id.clone(),
            };
            let mut keyframes = Keyframes {
                owner: &owner,
                shown: spans,
                issues,
            };
            let mut check = |property: &str, keyed: Keyed<'_>| {
                if let Keyed::Times(times, before, after) = keyed {
                    keyframes.check_times(property, times, before, after);
                }
            };
            match &source.generator {
                Some(Generator::Shapes { items }) => {
                    crate::shapes::for_each_keyed_item(items, "items", &mut check);
                }
                Some(Generator::Layout { root }) => root.for_each_keyed("root", &mut check),
                Some(Generator::Text { text, style }) => {
                    crate::text_animation::for_each_keyed_animator(
                        &style.animators,
                        "style.animators",
                        &mut check,
                    );
                    crate::text::for_each_keyed_style(style, "style", &mut check);
                    crate::text::for_each_keyed_run_style(text, "text", &mut check);
                }
                Some(Generator::Effect { effect }) => {
                    effect_keyed(effect, "effect.params", &mut check);
                }
                Some(Generator::Fill { .. }) | None => {}
            }
        }
    }

    /// Empty subpaths and paints without geometry in every shapes generator and layout shape
    /// node: sources' first, then composition nodes'.
    fn lint_shapes(&self, issues: &mut Issues) {
        let lint =
            |owner: &ShapeLintOwner, generator: &Generator, issues: &mut Issues| match generator {
                Generator::Shapes { items } => {
                    lint_shape_items(owner, items, "items", issues);
                }
                Generator::Layout { root } => root.walk(|at, node| {
                    if let Some(shape) = &node.shape {
                        lint_shape_items(owner, &shape.items, &format!("{at}.shape.items"), issues);
                    }
                }),
                Generator::Fill { .. } | Generator::Text { .. } | Generator::Effect { .. } => {}
            };
        for source in &self.sources {
            if let Some(generator) = &source.generator {
                let owner = ShapeLintOwner::Source {
                    source: source.id.clone(),
                };
                lint(&owner, generator, issues);
            }
        }
        for composition in &self.compositions {
            for node in &composition.nodes {
                if let crate::NodeOp::Generator { generator, .. } = &node.op {
                    let owner = ShapeLintOwner::Node {
                        composition: composition.id.clone(),
                        node: node.id.clone(),
                    };
                    lint(&owner, generator, issues);
                }
            }
        }
    }

    /// The video-track clips that certainly cover the whole frame opaquely outside their
    /// transitions: composited (not a matte) and [`is_opaque_full_frame`].
    fn covering_clips<'a>(&'a self, mattes: &HashSet<&ClipId>) -> Covers<'a> {
        let sources = self
            .sources
            .iter()
            .map(|source| (&source.id, source))
            .collect::<HashMap<_, _>>();
        let mut tracks = Vec::new();
        for (order, track) in self.timeline.tracks.iter().enumerate() {
            if track.kind != TrackKind::Video {
                continue;
            }
            let mut mixed: HashMap<&ClipId, Vec<(i64, i64)>> = HashMap::new();
            for transition in &track.transitions {
                for clip in [&transition.from_clip, &transition.to_clip] {
                    mixed
                        .entry(clip)
                        .or_default()
                        .push(span(transition.timeline_range));
                }
            }
            let mut stretches = Vec::new();
            for clip in &track.clips {
                if mattes.contains(&clip.id)
                    || !sources
                        .get(&clip.source_id)
                        .is_some_and(|source| is_opaque_full_frame(source, clip))
                {
                    continue;
                }
                let mut mixed = mixed.remove(&clip.id).unwrap_or_default();
                mixed.sort_unstable();
                let (mut first, end) = span(clip.timeline_range);
                for (from, to) in mixed {
                    if from > first {
                        stretches.push(Stretch {
                            first,
                            last: end.min(from - 1),
                            clip: &clip.id,
                        });
                    }
                    first = first.max(to + 1);
                }
                if first <= end {
                    stretches.push(Stretch {
                        first,
                        last: end,
                        clip: &clip.id,
                    });
                }
            }
            if !stretches.is_empty() {
                stretches.sort_unstable();
                tracks.push((order, stretches));
            }
        }
        Covers { tracks }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Stretch<'a> {
    first: i64,
    last: i64,
    clip: &'a ClipId,
}

/// Where a clip of each track covers the whole frame opaquely, by track position: the stretches
/// of its clips outside their transitions, in time order. The stretches of one track are
/// disjoint, since clips meet only in their transitions.
struct Covers<'a> {
    tracks: Vec<(usize, Vec<Stretch<'a>>)>,
}

impl<'a> Covers<'a> {
    /// The clip on the first track after `order` that covers the frame for all of `range`.
    fn over(&self, order: usize, range: TimeRange) -> Option<&'a ClipId> {
        let (first, last) = span(range);
        let later = self.tracks.partition_point(|(track, _)| *track <= order);
        self.tracks[later..].iter().find_map(|(_, stretches)| {
            let after = stretches.partition_point(|stretch| stretch.first <= first);
            let stretch = &stretches[after.checked_sub(1)?];
            (stretch.last >= last).then_some(stretch.clip)
        })
    }
}

struct ManyReads<'a> {
    reads: crate::time_offset::ShiftedReads<'a>,
    videos: HashMap<&'a SourceId, usize>,
    many: HashMap<&'a CompositionId, Vec<(usize, &'a SourceId, u64)>>,
}

impl<'a> ManyReads<'a> {
    fn of(project: &'a Project) -> Self {
        Self {
            reads: crate::time_offset::shifted_reads(project),
            videos: project
                .sources
                .iter()
                .enumerate()
                .filter(|(_, source)| source.kind == MediaKind::Video)
                .map(|(order, source)| (&source.id, order))
                .collect(),
            many: HashMap::new(),
        }
    }

    fn lint(&mut self, clip: &'a crate::Clip, issues: &mut Issues) {
        use crate::time_offset::Read;
        let Some((composition, reads)) = clip
            .composition
            .as_ref()
            .and_then(|reference| self.reads.get_key_value(&reference.id))
        else {
            return;
        };
        let many = self.many.entry(composition).or_insert_with(|| {
            let mut many: Vec<_> = reads
                .iter()
                .filter_map(|(read, &count)| match read {
                    Read::Source(source) if count > UNREPORTED_SHIFTED_READS => {
                        Some((*self.videos.get(source)?, *source, count))
                    }
                    _ => None,
                })
                .collect();
            many.sort_unstable();
            many
        });
        let count = |read| reads.get(&read).copied().unwrap_or(0);
        let own = self
            .videos
            .get_key_value(&clip.source_id)
            .map(|(&source, &order)| {
                let count = count(Read::Source(source)).saturating_add(count(Read::Clip));
                (order, source, count)
            })
            .filter(|(_, _, count)| *count > UNREPORTED_SHIFTED_READS);
        let at = own.map_or(many.len(), |(order, ..)| {
            many.partition_point(|(other, ..)| *other < order)
        });
        let others = many[at..]
            .iter()
            .filter(|(order, ..)| own.is_none_or(|(own, ..)| own != *order));
        for (_, source, count) in many[..at].iter().chain(&own).chain(others) {
            issues.push(|| LintIssue::ManyShiftedReads {
                clip: clip.id.clone(),
                source: (*source).clone(),
                count: *count,
            });
        }
    }
}

/// Whether a clip draws an opaque fill over the whole frame: a generated fill of opaque
/// paint with no transform, blend, mask or composition.
fn is_opaque_full_frame(source: &crate::MediaSource, clip: &crate::Clip) -> bool {
    let opaque = source.kind == MediaKind::Generated
        && matches!(&source.generator, Some(Generator::Fill { paint }) if paint_is_opaque(paint));
    opaque
        && clip.visual == crate::VisualProperties::default()
        && clip.blend_mode == crate::ClipBlendMode::Normal
        && clip.composition.is_none()
        && clip.masks.is_empty()
        && clip.matte.is_none()
}

fn paint_is_opaque(paint: &Paint) -> bool {
    match paint {
        Paint::Solid { color } => color.alpha >= 1.0,
        Paint::LinearGradient { stops, .. }
        | Paint::RadialGradient { stops, .. }
        | Paint::ConicGradient { stops, .. } => stops.iter().all(|stop| stop.color.alpha >= 1.0),
    }
}

/// The project's frames as the engine renders them: frame `k` at
/// [`FrameRate::frame_start`], its exact start rounded down to a tick.
struct FrameGrid {
    rate: FrameRate,
}

impl FrameGrid {
    fn new(project: &Project) -> Self {
        Self {
            rate: project.settings.frame_rate,
        }
    }

    fn on_grid(&self, time: MediaTime) -> bool {
        self.rate
            .frame_at_or_before(time)
            .and_then(|frame| self.rate.frame_start(frame))
            == Some(time)
    }

    /// Whether a frame shows a transition over `range` as a mix, i.e. the evaluator's progress
    /// `clamp((t - start + F/2) / D, 0, 1)` is below 1 at some frame start `t` in the range.
    /// Progress grows with `t`, so the first frame start decides. Unsure counts as shown.
    fn shows_mixed(&self, range: TimeRange) -> bool {
        let first = self
            .rate
            .frame_at_or_before(range.start())
            .and_then(|frame| {
                let start = self.rate.frame_start(frame)?;
                if start == range.start() {
                    Some(start)
                } else {
                    self.rate.frame_start(frame.checked_add(1)?)
                }
            });
        let Some(first) = first else {
            return true;
        };
        let num = i128::from(self.rate.numerator());
        let elapsed = i128::from(first.ticks()) - i128::from(range.start().ticks());
        let duration = i128::from(range.end().ticks()) - i128::from(range.start().ticks());
        // Scaled by 2 * num, as the evaluator's `centred_progress` is.
        first < range.end()
            && 2 * num * elapsed
                + i128::from(TICKS_PER_SECOND) * i128::from(self.rate.denominator())
                < 2 * num * duration
    }

    fn shorter_than_a_frame(&self, range: TimeRange) -> bool {
        let duration = i128::from(range.end().ticks()) - i128::from(range.start().ticks());
        duration * i128::from(self.rate.numerator())
            < i128::from(TICKS_PER_SECOND) * i128::from(self.rate.denominator())
    }

    fn check(&self, owner: &LintOwner, range: TimeRange, issues: &mut Issues) {
        for (edge, time) in [
            (LintEdge::Start, range.start()),
            (LintEdge::End, range.end()),
        ] {
            if !self.on_grid(time) {
                issues.push(|| LintIssue::OffFrameBoundary {
                    owner: owner.clone(),
                    edge,
                    time,
                });
            }
        }
    }
}

/// Finds keyframes no shown time depends on. `shown` holds every tick span (first, last) the
/// owner may be shown at.
struct Keyframes<'a> {
    owner: &'a LintOwner,
    shown: &'a [(i64, i64)],
    issues: &'a mut Issues,
}

/// The first and last ticks of `range`.
fn span(range: TimeRange) -> (i64, i64) {
    (range.start().ticks(), range.end().ticks() - 1)
}

const UNREPORTED_SHIFTED_READS: u64 = 4;

fn widened(spans: &[(i64, i64)], (earliest, latest): (i64, i64)) -> Vec<(i64, i64)> {
    spans
        .iter()
        .map(|&(first, last)| (first.saturating_add(earliest), last.saturating_add(latest)))
        .collect()
}

impl Keyframes<'_> {
    fn check_clip(&mut self, clip: &crate::Clip, shutter_sampled: &[(i64, i64)]) {
        let visual = &clip.visual;
        let mut blurred = Keyframes {
            owner: self.owner,
            shown: shutter_sampled,
            issues: &mut *self.issues,
        };
        blurred.check_point("visual.position", &visual.position);
        blurred.check("visual.scale", &visual.scale);
        blurred.check("visual.rotation_degrees", &visual.rotation_degrees);
        blurred.check("visual.opacity", &visual.opacity);
        for (index, mask) in clip.masks.iter().enumerate() {
            self.check_geometry(&format!("masks[{index}].shape"), &mask.shape);
            self.check(&format!("masks[{index}].feather"), &mask.feather);
        }
        if let crate::TimeMap::Curve {
            keyframes,
            before,
            after,
        } = &clip.time_map
        {
            let times = keyframes.iter().map(|key| key.time).collect::<Vec<_>>();
            self.check_times("time_map", &times, *before, *after);
        }
        self.check("audio.gain", &clip.audio.gain);
        self.check("audio.pan", &clip.audio.pan);
        for (index, effect) in clip.audio.effects.iter().enumerate() {
            effect.for_each_param(&mut |param| {
                self.check(
                    &format!("audio.effects[{index}].{}", param.path()),
                    param.value,
                );
            });
        }
    }

    fn check_geometry(&mut self, at: &str, geometry: &ShapeGeometry) {
        geometry.for_each_keyed(at, &mut |property, keyed| {
            if let Keyed::Times(times, before, after) = keyed {
                self.check_times(property, times, before, after);
            }
        });
    }

    fn check_point(&mut self, property: &str, animated: &AnimatedPoint) {
        visit_keyed_point(property, animated, &mut |property, keyed| {
            if let Keyed::Times(times, before, after) = keyed {
                self.check_times(property, times, before, after);
            }
        });
    }

    fn check<T: Placed>(&mut self, property: &str, animated: &Animated<T>) {
        visit_keyed(property, animated, &mut |property, keyed| {
            if let Keyed::Times(times, before, after) = keyed {
                self.check_times(property, times, before, after);
            }
        });
    }

    fn check_times(
        &mut self,
        property: &str,
        times: &[MediaTime],
        before: Extrapolation,
        after: Extrapolation,
    ) {
        let [start, .., end] = times else {
            return self.check_held(property, times, &[]);
        };
        let shown_before = self.shown.iter().any(|&(first, _)| first < start.ticks());
        let shown_after = self.shown.iter().any(|&(_, last)| last > end.ticks());
        let shown_at_the_end = self.shown.iter().any(|&(_, last)| last >= end.ticks());
        let repeats = |extrapolation| {
            matches!(
                extrapolation,
                Extrapolation::Repeat | Extrapolation::RepeatOffset | Extrapolation::PingPong
            )
        };
        let wraps_at_the_end = matches!(after, Extrapolation::Repeat | Extrapolation::RepeatOffset);
        if (shown_before && repeats(before))
            || (shown_after && repeats(after))
            || (shown_at_the_end && wraps_at_the_end)
        {
            return;
        }
        let mut continued = Vec::new();
        if shown_before && before == Extrapolation::Linear {
            continued.push(1);
        }
        if shown_after && after == Extrapolation::Linear {
            continued.push(times.len() - 2);
        }
        self.check_held(property, times, &continued);
    }

    /// Keyframe `i` affects values only strictly between its neighbors' times (open-ended for
    /// the first and last), so outside every shown tick it has no effect.
    fn check_held(&mut self, property: &str, times: &[MediaTime], reached_anyway: &[usize]) {
        for (index, time) in times.iter().enumerate() {
            let after = index.checked_sub(1).map_or(i64::MIN, |previous| {
                times[previous].ticks().saturating_add(1)
            });
            let before = times
                .get(index + 1)
                .map_or(i64::MAX, |next| next.ticks().saturating_sub(1));
            let reached = reached_anyway.contains(&index)
                || self
                    .shown
                    .iter()
                    .any(|&(first, last)| after.max(first) <= before.min(last));
            if !reached {
                self.issues.push(|| LintIssue::UnreachedKeyframe {
                    owner: self.owner.clone(),
                    property: property.to_owned(),
                    time: *time,
                });
            }
        }
    }
}

/// Every tick span (first, last) each composition and each generated or composition source
/// may be shown at.
///
/// Composition time comes from a clip's [`crate::ClipComposition`] mapping, a composition
/// source's picture time, or a parent composition drawing it as a group. Picture time comes
/// from a clip's source range through its time map, a media node's `start` plus its
/// composition's time, or the range of source times its time map names. Spans may over-cover,
/// so a keyframe outside all of them is certainly unreached. Anything whose time cannot be
/// represented is left out with all it shows.
#[derive(Default)]
struct Shown<'a> {
    compositions: HashMap<&'a CompositionId, Vec<(i64, i64)>>,
    sources: HashMap<&'a SourceId, Vec<(i64, i64)>>,
}

impl<'a> Shown<'a> {
    fn of(project: &'a Project) -> Self {
        let (base, unbounded) = Self::clips(project);
        let mut shown = base.propagated(project);
        shown.drop_unbounded(project, unbounded);
        shown
    }

    /// What the clips show directly (sources at their time-mapped picture times, compositions at
    /// their mapped times), and the compositions mapped to unrepresentable times.
    fn clips(project: &'a Project) -> (Self, Vec<&'a CompositionId>) {
        let mut base = Self::default();
        let mut unbounded = Vec::new();
        for clip in project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
        {
            let picture = match &clip.time_map {
                crate::TimeMap::Freeze { source_time } => {
                    (source_time.ticks(), source_time.ticks())
                }
                crate::TimeMap::Forward
                | crate::TimeMap::Reverse
                | crate::TimeMap::Loop { .. }
                | crate::TimeMap::Curve { .. } => span(clip.source_range),
            };
            base.sources
                .entry(&clip.source_id)
                .or_default()
                .push(picture);
            if let Some(composition) = &clip.composition {
                let start = clip.timeline_range.start();
                let last = MediaTime(clip.timeline_range.end().ticks() - 1);
                match (
                    composition.local_time(start, start),
                    composition.local_time(start, last),
                ) {
                    (Some(first), Some(last)) => base
                        .compositions
                        .entry(&composition.id)
                        .or_default()
                        .push((first.ticks(), last.ticks())),
                    _ => unbounded.push(&composition.id),
                }
            }
        }
        (base, unbounded)
    }

    /// Extends `self` with what it shows in turn: composition sources' compositions, groups'
    /// compositions, and media nodes' sources. Each pass adds one level; the graph is acyclic,
    /// so one pass per composition and source reaches every level.
    fn propagated(mut self, project: &'a Project) -> Self {
        self.normalize();
        let mut shown = Self {
            compositions: self.compositions.clone(),
            sources: self.sources.clone(),
        };
        let shifts: HashMap<&CompositionId, Vec<(i64, i64)>> = project
            .compositions
            .iter()
            .filter_map(|composition| {
                Some((
                    &composition.id,
                    crate::time_offset::shift_spans(composition)?,
                ))
            })
            .collect();
        for _ in 0..=project.compositions.len() + project.sources.len() {
            let mut next = Self {
                compositions: self.compositions.clone(),
                sources: self.sources.clone(),
            };
            for source in &project.sources {
                if let (Some(composition), Some(spans)) =
                    (&source.composition, shown.sources.get(&source.id))
                {
                    extend_merged(next.compositions.entry(composition).or_default(), spans);
                }
            }
            for composition in &project.compositions {
                let Some(spans) = shown.compositions.get(&composition.id) else {
                    continue;
                };
                let shifts = shifts.get(&composition.id);
                for (position, node) in composition.nodes.iter().enumerate() {
                    let shifted = shifts.map(|shifts| widened(spans, shifts[position]));
                    let spans = shifted.as_ref().unwrap_or(spans);
                    match &node.op {
                        crate::NodeOp::Group { composition, .. } => {
                            extend_merged(next.compositions.entry(composition).or_default(), spans);
                        }
                        crate::NodeOp::Media {
                            source_id,
                            time_map: Some(map),
                            ..
                        } => {
                            extend_merged(
                                next.sources.entry(source_id).or_default(),
                                &[map.shown_bounds().unwrap_or((0, i64::MAX))],
                            );
                        }
                        crate::NodeOp::Media {
                            source_id, start, ..
                        } => {
                            let started = widened(spans, (start.ticks(), start.ticks()));
                            extend_merged(next.sources.entry(source_id).or_default(), &started);
                        }
                        _ => {}
                    }
                }
            }
            next.normalize();
            if next.compositions == shown.compositions && next.sources == shown.sources {
                break;
            }
            shown = next;
        }
        shown
    }

    /// Leaves out the compositions in `unbounded` and what they draw (groups' compositions and
    /// media nodes' sources).
    fn drop_unbounded(&mut self, project: &'a Project, mut unbounded: Vec<&'a CompositionId>) {
        if unbounded.is_empty() {
            return;
        }
        let compositions = project
            .compositions
            .iter()
            .map(|composition| (&composition.id, composition))
            .collect::<HashMap<_, _>>();
        let drawn = project
            .sources
            .iter()
            .filter_map(|source| Some((&source.id, source.composition.as_ref()?)))
            .collect::<HashMap<_, _>>();
        let mut left_out = HashSet::new();
        while let Some(id) = unbounded.pop() {
            if !left_out.insert(id) {
                continue;
            }
            self.compositions.remove(id);
            let Some(composition) = compositions.get(id) else {
                continue;
            };
            for node in &composition.nodes {
                match &node.op {
                    crate::NodeOp::Group { composition, .. } => {
                        if self.compositions.contains_key(composition) {
                            unbounded.push(composition);
                        }
                    }
                    crate::NodeOp::Media { source_id, .. } => {
                        self.sources.remove(source_id);
                        if let Some(inner) = drawn.get(source_id)
                            && self.compositions.contains_key(*inner)
                        {
                            unbounded.push(inner);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Sorts each list, merges spans that meet or touch, and bridges the narrowest gaps of a
    /// list past [`MAX_SHOWN_SPANS`] spans.
    fn normalize(&mut self) {
        self.compositions.values_mut().for_each(merge_spans);
        self.sources.values_mut().for_each(merge_spans);
    }
}

const MAX_SHOWN_SPANS: usize = 256;

fn extend_merged(list: &mut Vec<(i64, i64)>, spans: &[(i64, i64)]) {
    list.extend_from_slice(spans);
    merge_spans(list);
}

fn merge_spans(spans: &mut Vec<(i64, i64)>) {
    spans.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::with_capacity(spans.len());
    for &(first, last) in spans.iter() {
        match merged.last_mut() {
            Some(held) if first <= held.1.saturating_add(1) => held.1 = held.1.max(last),
            _ => merged.push((first, last)),
        }
    }
    if merged.len() > MAX_SHOWN_SPANS {
        let mut gaps = (0..merged.len() - 1).collect::<Vec<_>>();
        let gap = |at: usize| merged[at + 1].0.saturating_sub(merged[at].1);
        let bridged = merged.len() - MAX_SHOWN_SPANS;
        gaps.select_nth_unstable_by_key(bridged - 1, |&at| (gap(at), at));
        let mut bridge = vec![false; merged.len() - 1];
        for &at in &gaps[..bridged] {
            bridge[at] = true;
        }
        let mut kept: Vec<(i64, i64)> = Vec::with_capacity(MAX_SHOWN_SPANS);
        for (at, &span) in merged.iter().enumerate() {
            match kept.last_mut() {
                Some(held) if at > 0 && bridge[at - 1] => held.1 = held.1.max(span.1),
                _ => kept.push(span),
            }
        }
        merged = kept;
    }
    *spans = merged;
}

/// Calls `visit` with each keyframed setting of a node, by its path in the node
/// (`effect.params.radius`, `generator.items[0].transform.scale`, ...), and its times.
pub(crate) fn node_keyed(
    op: &crate::NodeOp,
    visit: &mut impl FnMut(&str, crate::animation::Keyed<'_>),
) {
    use crate::animation::{visit_keyed, visit_keyed_point};
    match op {
        crate::NodeOp::Effect { effect, .. } => effect_keyed(effect, "effect.params", visit),
        crate::NodeOp::Transition {
            effect, progress, ..
        } => {
            effect_keyed(effect, "effect.params", visit);
            visit_keyed("progress", progress, visit);
        }
        crate::NodeOp::Transform { transform, .. } => {
            visit_keyed_point("transform.position", &transform.position, visit);
            visit_keyed("transform.scale", &transform.scale, visit);
            visit_keyed(
                "transform.rotation_degrees",
                &transform.rotation_degrees,
                visit,
            );
            visit_keyed("transform.opacity", &transform.opacity, visit);
        }
        crate::NodeOp::Merge { layers } => {
            for (index, layer) in layers.iter().enumerate() {
                visit_keyed(&format!("layers[{index}].opacity"), &layer.opacity, visit);
            }
        }
        crate::NodeOp::KeyMix { opacity, .. } => visit_keyed("opacity", opacity, visit),
        crate::NodeOp::ShapeMask { masks, .. } => {
            for (index, mask) in masks.iter().enumerate() {
                mask.shape
                    .for_each_keyed(&format!("masks[{index}].shape"), visit);
                visit_keyed(&format!("masks[{index}].feather"), &mask.feather, visit);
            }
        }
        crate::NodeOp::Group { controls, .. } => {
            for (name, value) in controls {
                visit_keyed(&format!("controls.{name}"), value, visit);
            }
        }
        crate::NodeOp::Generator { generator, .. } => match generator {
            Generator::Shapes { items } => {
                crate::shapes::for_each_keyed_item(items, "generator.items", visit);
            }
            Generator::Layout { root } => root.for_each_keyed("generator.root", visit),
            Generator::Text { text, style } => {
                crate::text_animation::for_each_keyed_animator(
                    &style.animators,
                    "generator.style.animators",
                    visit,
                );
                crate::text::for_each_keyed_style(style, "generator.style", visit);
                crate::text::for_each_keyed_run_style(text, "generator.text", visit);
            }
            Generator::Effect { effect } => {
                effect_keyed(effect, "generator.effect.params", visit);
            }
            Generator::Fill { .. } => {}
        },
        crate::NodeOp::Clip {}
        | crate::NodeOp::Media { .. }
        | crate::NodeOp::Matte { .. }
        | crate::NodeOp::GroupInput { .. }
        | crate::NodeOp::TimeOffset { .. } => {}
    }
}

pub(crate) fn effect_keyed(
    effect: &crate::ClipEffect,
    at: &str,
    visit: &mut impl FnMut(&str, crate::animation::Keyed<'_>),
) {
    for (name, value) in &effect.params {
        crate::animation::visit_keyed(&format!("{at}.{name}"), value, visit);
    }
}

/// Reports a content tree's empty subpaths and paints with nothing before them, in document
/// order. Returns whether the items hold any geometry, for an enclosing group's paints.
fn lint_shape_items(
    owner: &ShapeLintOwner,
    items: &[ShapeItem],
    at: &str,
    issues: &mut Issues,
) -> bool {
    let mut geometry = false;
    for (index, item) in items.iter().enumerate() {
        let at = format!("{at}[{index}]");
        match item {
            ShapeItem::Group { items, .. } => {
                geometry |= lint_shape_items(owner, items, &format!("{at}.items"), issues);
            }
            ShapeItem::Rectangle(_) | ShapeItem::Ellipse(_) | ShapeItem::Polystar(_) => {
                geometry = true;
            }
            ShapeItem::Path(path) => {
                geometry = true;
                let paths: Vec<&crate::Path> = match &path.path {
                    Animated::Constant { value } => vec![value],
                    Animated::Keyframes { keyframes, .. } => {
                        keyframes.iter().map(|keyframe| &keyframe.value).collect()
                    }
                    Animated::Data(_) | Animated::Split { .. } => Vec::new(),
                };
                // Keyframes share their structure, so the first tells.
                if let Some(first) = paths.first() {
                    for (subpath, entry) in first.subpaths.iter().enumerate() {
                        if entry.vertices.is_empty() {
                            issues.push(|| LintIssue::EmptySubpath {
                                owner: owner.clone(),
                                at: format!("{at}.path.subpaths[{subpath}]"),
                            });
                        }
                    }
                }
            }
            ShapeItem::Fill { .. } | ShapeItem::Stroke(_) => {
                if !geometry {
                    issues.push(|| LintIssue::PaintWithoutGeometry {
                        owner: owner.clone(),
                        at,
                    });
                }
            }
            ShapeItem::Trim(_) => {}
        }
    }
    geometry
}

/// Each of `animators` that sets nothing, under `at`.
fn empty_animators(
    owner: &LintOwner,
    animators: &[crate::TextAnimator],
    at: &str,
    issues: &mut Issues,
) {
    for (index, animator) in animators.iter().enumerate() {
        if animator.properties.is_empty() {
            issues.push(|| LintIssue::EmptyTextAnimator {
                owner: owner.clone(),
                at: format!("{at}[{index}]"),
            });
        }
    }
}

/// Each cue's timeline range, and each timed run's, against the frame grid.
fn lint_cues(grid: &FrameGrid, track: &crate::Track, issues: &mut Issues) {
    for (index, cue) in track
        .captions
        .iter()
        .flat_map(|captions| captions.cues.iter())
        .enumerate()
    {
        let owner = LintOwner::Cue {
            track: track.id.clone(),
            index,
        };
        grid.check(&owner, cue.timeline_range, issues);
        // A karaoke switch between frames shows at the next frame, so check each run's ends on the
        // timeline.
        for (run, timed) in cue.text.runs().iter().enumerate() {
            let Some(time) = timed.time else {
                continue;
            };
            let start = cue.timeline_range.start().ticks();
            let Ok(range) = alpha2_time::TimeRange::new(
                MediaTime(start.saturating_add(time.start.ticks())),
                MediaTime(start.saturating_add(time.end.ticks())),
            ) else {
                continue;
            };
            let owner = LintOwner::CueRun {
                track: track.id.clone(),
                cue: index,
                run,
            };
            grid.check(&owner, range, issues);
        }
    }
}

enum ShownCues<'a> {
    Known(std::borrow::Cow<'a, [crate::CaptionCue]>),
    Speakers(Vec<&'a str>),
}

fn shown_cues<'a>(project: &'a crate::Project, captions: &'a crate::Captions) -> ShownCues<'a> {
    let own = ShownCues::Known(std::borrow::Cow::Borrowed(&captions.cues));
    let Some(from) = &captions.from_words else {
        return own;
    };
    let Some(set) = project.data.iter().find(|set| set.id == from.data) else {
        return own;
    };
    let crate::DataValues::Words(words) = &set.values else {
        return own;
    };
    match set.anchor {
        crate::DataAnchor::Timeline => ShownCues::Known(std::borrow::Cow::Owned(
            crate::group_words(words, from.max_chars),
        )),
        crate::DataAnchor::Source { .. } => ShownCues::Speakers(
            words
                .iter()
                .filter_map(|word| word.speaker.as_deref())
                .collect(),
        ),
    }
}

/// A caption track's animators: keyframes in cue time against every cue's span, empty
/// animators, then styles no cue takes.
fn lint_caption_animators(
    project: &crate::Project,
    track: &TrackId,
    captions: &crate::Captions,
    issues: &mut Issues,
) {
    let owner = LintOwner::CaptionTrack {
        track: track.clone(),
    };
    let shown = shown_cues(project, captions);
    if let ShownCues::Known(cues) = &shown {
        let mut spans = cues
            .iter()
            .filter_map(|cue| cue.timeline_range.duration())
            .map(|duration| (0, duration.ticks().saturating_sub(1)))
            .collect::<Vec<_>>();
        merge_spans(&mut spans);
        let mut keyframes = Keyframes {
            owner: &owner,
            shown: &spans,
            issues,
        };
        let mut check = |property: &str, keyed: Keyed<'_>| {
            if let Keyed::Times(times, before, after) = keyed {
                keyframes.check_times(property, times, before, after);
            }
        };
        crate::text_animation::for_each_keyed_animator(
            &captions.style.animators,
            "style.animators",
            &mut check,
        );
        crate::text::for_each_keyed_style(&captions.style, "style", &mut check);
    }
    empty_animators(&owner, &captions.style.animators, "style.animators", issues);
    let timed = match &shown {
        ShownCues::Known(cues) => cues
            .iter()
            .any(|cue| cue.text.runs().iter().any(|run| run.time.is_some())),
        ShownCues::Speakers(_) => true,
    };
    if !timed {
        let highlights = captions
            .style
            .highlight
            .is_some()
            .then(|| "style.highlight".to_owned())
            .into_iter()
            .chain(
                captions
                    .styles
                    .iter()
                    .filter(|(_, patch)| matches!(patch.highlight, Some(Some(_))))
                    .map(|(name, _)| format!("styles.{name}.highlight")),
            );
        for at in highlights {
            issues.push(|| LintIssue::HighlightWithoutTimedRuns {
                owner: owner.clone(),
                at,
            });
        }
    }
    let taken: HashSet<&str> = match &shown {
        ShownCues::Known(cues) => cues
            .iter()
            .filter_map(|cue| cue.style.as_deref().or(cue.speaker.as_deref()))
            .collect(),
        ShownCues::Speakers(speakers) => speakers.iter().copied().collect(),
    };
    for name in captions.styles.keys() {
        if !taken.contains(name.as_str()) {
            issues.push(|| LintIssue::UnusedCaptionStyle {
                track: track.clone(),
                style: name.clone(),
            });
        }
    }
}
