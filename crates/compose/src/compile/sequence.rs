use std::collections::{BTreeMap, HashSet};

use alpha2_model::{Clip, ClipBlendMode, ClipEffect, ClipId, ClipTransition, TimeMap, TrackKind};
use alpha2_time::TimeRange;

use crate::ComposeError;
use crate::lower::SequencePrim;
use crate::spec::Transition;

use super::join::{Span, meets};
use super::motion::Ramp;
use super::timeline::{check_lanes, is_crossfade, transition_effect_id, transition_ticks};
use super::{Context, Hold, Lane, Lanes, Slot, range, seconds};

struct Scene {
    lanes: Lanes,
    node: Span,
    path: String,
}

#[derive(Default)]
struct Sides {
    into: Option<ClipId>,
    out: Option<ClipId>,
    drawn: Vec<Clip>,
}

#[derive(Clone, Copy, PartialEq)]
enum Join {
    Engine,
    Layers,
    Nothing,
}

impl Context<'_> {
    #[inline(never)]
    pub(super) fn emit_sequence(
        &mut self,
        sequence: &SequencePrim,
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let scenes = self.emit_scenes(sequence, slot)?;
        let lanes = match sequence.transition.as_ref() {
            Some(transition) if transition_ticks(transition) > 0 => {
                self.join_scenes(scenes, transition, slot, &sequence.head.path)?
            }
            _ => {
                let mut lanes = Lanes::default();
                for (index, scene) in scenes.into_iter().enumerate() {
                    lanes.share(scene.lanes);
                    check_lanes(&lanes, &sequence.head.path, &format!("child {index}"))?;
                }
                lanes
            }
        };
        out.stack(lanes);
        Ok(())
    }

    fn emit_scenes(
        &mut self,
        sequence: &SequencePrim,
        slot: &Slot,
    ) -> Result<Vec<Scene>, ComposeError> {
        let end = slot.start + slot.own;
        let overlap = sequence.transition.as_ref().map_or(0, transition_ticks);
        let mut cursor = slot.start;
        let mut scenes = Vec::<Scene>::new();
        let mut prior: Option<(i64, i64, &str)> = None;
        for (index, child) in sequence.children.iter().enumerate() {
            let path = &child.head().path;
            let length = self.length(child)?.resolve();
            let joined = index > 0 && overlap > 0;
            let too_short = |path: &str, side: &str| {
                let overlap = seconds(overlap);
                let message = format!("it is shorter than the {overlap} s transition {side} it");
                Err(ComposeError::new(path, message))
            };
            if joined
                && let Some((_, prior_length, prior_path)) = prior
                && prior_length < overlap
            {
                return too_short(prior_path, "out of");
            }
            if joined && length < overlap {
                return too_short(path, "into");
            }
            let start = if joined { cursor - overlap } else { cursor };
            if start >= end {
                for late in &sequence.children[index..] {
                    self.warn_starts_after_end(&late.head().path, "its parent");
                }
                break;
            }
            if joined
                && index > 1
                && let Some((prior_start, prior_length, prior_path)) = prior
                && start < prior_start + overlap
            {
                return Err(ComposeError::new(
                    prior_path,
                    format!(
                        "it lasts {} s, shorter than the two {} s transitions around it",
                        seconds(prior_length),
                        seconds(overlap)
                    ),
                ));
            }
            let own = length.min(end - start);
            let is_last = index + 1 == sequence.children.len() || start + length - overlap >= end;
            let len = if is_last && slot.hold == Hold::Freeze {
                slot.start + slot.len - start
            } else {
                own
            };
            let child_slot = Slot {
                start,
                len,
                own,
                hold: if len > own { Hold::Freeze } else { Hold::None },
                ..slot.clone()
            };
            let mut lanes = Lanes::default();
            self.emit(child, &child_slot, &mut lanes)?;
            let followed = overlap > 0 && !is_last;
            self.fade_join(
                &mut lanes,
                (start, start + len),
                if joined { overlap } else { 0 },
                if followed { overlap } else { 0 },
            );
            for lane in lanes.visual.iter_mut().chain(&mut lanes.audio) {
                self.mark_sound_owners(lane);
            }
            scenes.push(Scene {
                lanes,
                node: Span { start, len },
                path: path.clone(),
            });
            prior = Some((start, length, path));
            cursor = start + length;
        }
        Ok(scenes)
    }

    fn join_scenes(
        &mut self,
        mut scenes: Vec<Scene>,
        transition: &Transition,
        slot: &Slot,
        path: &str,
    ) -> Result<Lanes, ComposeError> {
        let (sides, joins) = self.plan_joins(&mut scenes, transition_ticks(transition), slot);
        if let Some(index) = joins.iter().position(|(join, _)| *join == Join::Layers)
            && !is_crossfade(transition)
        {
            let window = joins[index].1;
            let has_cues = scenes[index..=index + 1]
                .iter()
                .flat_map(|scene| &scene.lanes.visual)
                .filter_map(|lane| lane.captions.as_ref())
                .flat_map(|captions| &captions.cues)
                .any(|cue| meets(cue.timeline_range, window));
            let (is, instead) = if has_cues {
                (
                    "has captions there that overlap in time, which are placed with fonts",
                    "pass the fonts, or use crossfade",
                )
            } else {
                (
                    "changes what is under it there (an adjustment, or a blend mode)",
                    "use crossfade, or put the sequence's children in groups",
                )
            };
            return Err(ComposeError::new(
                &scenes[index + 1].path,
                format!(
                    "a {} transition joins two pictures, and this node or the one before it {is}; \
                     {instead}",
                    transition.kind
                ),
            ));
        }
        let mut lanes = Lanes::default();
        let mut base = None;
        let mut leaving: Option<ClipId> = None;
        for (index, (mut scene, mut side)) in scenes.into_iter().zip(sides).enumerate() {
            let before = index.checked_sub(1).map(|join| joins[join]);
            let after = joins.get(index).copied();
            let is_engine = |join: Option<(Join, TimeRange)>| {
                join.is_some_and(|(join, _)| join == Join::Engine)
            };
            side.into = side.into.filter(|_| is_engine(before));
            side.out = side.out.filter(|_| is_engine(after));
            let used = [side.into.clone(), side.out.clone()];
            side.drawn
                .retain(|clip| used.contains(&Some(clip.id.clone())));
            self.place_drawn(&mut scene, side.drawn, slot);
            for (joined, opacity) in [(before, [0.0, 1.0]), (after, [1.0, 0.0])] {
                if let Some((Join::Layers, window)) = joined {
                    fade_layers(&mut scene.lanes, window, transition, opacity);
                }
            }
            let mut fresh = scene.lanes;
            base = match before {
                Some((Join::Engine, window)) => {
                    let base: usize = base.expect("a side is drawn on a lane");
                    let mut incoming = fresh.visual.remove(0);
                    let outgoing = &mut lanes.visual[base];
                    if !outgoing.keys_the_same_duckers(&incoming) {
                        self.take_sound_out(outgoing, &mut fresh.audio);
                        self.take_sound_out(&mut incoming, &mut fresh.audio);
                    }
                    outgoing.absorb(incoming);
                    outgoing.transitions.push(ClipTransition {
                        from_clip: leaving.take().expect("the side before is drawn"),
                        to_clip: side.into.expect("this side is drawn"),
                        timeline_range: window,
                        easing: transition
                            .easing
                            .clone()
                            .unwrap_or(alpha2_model::Easing::Linear),
                        effect: ClipEffect {
                            id: transition_effect_id(&transition.kind),
                            version: transition.version.unwrap_or(1),
                            params: transition.params.clone(),
                            resources: BTreeMap::new(),
                        },
                    });
                    lanes.share_over(base, fresh);
                    Some(base)
                }
                Some((Join::Layers, _)) => {
                    let first = lanes.visual.len();
                    lanes.stack(fresh);
                    Some(first)
                }
                Some((Join::Nothing, _)) | None => {
                    lanes.audio.append(&mut fresh.audio);
                    lanes.share(fresh).first().copied()
                }
            };
            leaving = side.out;
            check_lanes(&lanes, path, &format!("child {index}"))?;
        }
        Ok(lanes)
    }

    fn plan_joins(
        &mut self,
        scenes: &mut [Scene],
        overlap: i64,
        slot: &Slot,
    ) -> (Vec<Sides>, Vec<(Join, TimeRange)>) {
        let end = slot.start + slot.own;
        let windows = scenes
            .iter()
            .skip(1)
            .map(|scene| range(scene.node.start, (scene.node.start + overlap).min(end)))
            .collect::<Vec<_>>();
        let blank = |scene: &Scene, window| !shows(&scene.lanes.visual, window);
        let silent = windows
            .iter()
            .zip(scenes.windows(2))
            .map(|(&window, pair)| blank(&pair[0], window) && blank(&pair[1], window))
            .collect::<Vec<_>>();
        let given = |index: usize| (!silent.get(index)?).then(|| windows[index]);
        let mut sides = Vec::with_capacity(scenes.len());
        for (index, scene) in scenes.iter_mut().enumerate() {
            let windows = side_windows(scene, index.checked_sub(1).and_then(given), given(index));
            self.draw_cues_at(scene, windows);
            sides.push(self.sides(scene, windows));
        }
        let joins = sides
            .windows(2)
            .zip(&silent)
            .zip(windows.iter().copied())
            .map(|((pair, &silent), window)| {
                let join = match (&pair[0].out, &pair[1].into) {
                    _ if silent => Join::Nothing,
                    (Some(_), Some(_)) => Join::Engine,
                    _ => Join::Layers,
                };
                (join, window)
            })
            .collect::<Vec<_>>();
        (sides, joins)
    }

    fn draw_cues_at(
        &mut self,
        scene: &mut Scene,
        (into, out): (Option<TimeRange>, Option<TimeRange>),
    ) {
        let over = into.into_iter().chain(out).collect::<Vec<_>>();
        let visual = std::mem::take(&mut scene.lanes.visual);
        for mut lane in visual {
            let drawn = match &mut lane.captions {
                Some(captions) => self.cues_as_texts(captions, &over),
                None => Vec::new(),
            };
            let of_texts = Lane::new(TrackKind::Video, &lane.owners, &lane.path);
            if drawn.is_empty() || lane.extent().is_some() {
                scene.lanes.visual.push(lane);
            }
            scene
                .lanes
                .visual
                .extend(drawn.into_iter().map(|clips| Lane {
                    clips,
                    ..of_texts.clone()
                }));
        }
    }

    fn sides(
        &mut self,
        scene: &Scene,
        (into, out): (Option<TimeRange>, Option<TimeRange>),
    ) -> Sides {
        let lanes = &scene.lanes.visual;
        let mut sides = Sides::default();
        let mut cut = None;
        sides.into = into.and_then(|window| {
            self.alone(lanes, window).or_else(|| {
                cut = Some(window);
                let drawn = self.join_side(lanes, scene.node, window)?;
                sides.drawn.push(drawn.clone());
                Some(drawn.id)
            })
        });
        if into == out {
            sides.out.clone_from(&sides.into);
            return sides;
        }
        sides.out = out.and_then(|window| {
            let whole = self.alone(lanes, window).filter(|id| {
                let mut clips = lanes.iter().flat_map(|lane| &lane.clips);
                let is_cut_repeat = |clip: &Clip| {
                    clip.id == *id
                        && matches!(clip.time_map, TimeMap::Loop { .. })
                        && cut.is_some_and(|cut| meets(clip.timeline_range, cut))
                };
                !clips.any(is_cut_repeat)
            });
            whole.or_else(|| {
                let drawn = self.join_side(lanes, scene.node, window)?;
                sides.drawn.push(drawn.clone());
                Some(drawn.id)
            })
        });
        sides
    }

    fn alone(&self, lanes: &[Lane], window: TimeRange) -> Option<ClipId> {
        if cued(lanes, window) {
            return None;
        }
        let mattes = mattes_of(lanes);
        let mut shown = lanes
            .iter()
            .enumerate()
            .flat_map(|(index, lane)| lane.clips.iter().map(move |clip| (index, clip)))
            .filter(|(_, clip)| meets(clip.timeline_range, window) && !mattes.contains(&clip.id));
        let (lane, clip) = shown.next()?;
        let covers = clip.timeline_range.start() <= window.start()
            && clip.timeline_range.end() >= window.end();
        let is_a_picture = clip.matte.is_none()
            && clip.blend_mode == ClipBlendMode::Normal
            && !self.is_adjustment(clip);
        (lane == 0 && covers && is_a_picture && shown.next().is_none()).then(|| clip.id.clone())
    }

    fn place_drawn(&mut self, scene: &mut Scene, drawn: Vec<Clip>, slot: &Slot) {
        if drawn.is_empty() {
            return;
        }
        let Span { start, len } = scene.node;
        let (mut from, mut to) = (start, start + len);
        for clip in &drawn {
            let covered = clip.timeline_range;
            if covered.start().ticks() == start {
                from = covered.end().ticks();
            } else {
                to = covered.start().ticks();
            }
        }
        let is_cut = |clip: &Clip| {
            drawn
                .iter()
                .any(|drawn| meets(drawn.timeline_range, clip.timeline_range))
        };
        for lane in &mut scene.lanes.visual {
            if lane
                .clips
                .iter()
                .any(|clip| is_cut(clip) && self.sounds(clip))
            {
                self.take_sound_out(lane, &mut scene.lanes.audio);
            }
            lane.clips = std::mem::take(&mut lane.clips)
                .into_iter()
                .flat_map(|clip| {
                    if is_cut(&clip) {
                        self.clip_window(&clip, range(from, to))
                    } else {
                        vec![clip]
                    }
                })
                .collect();
            lane.transitions.retain(|transition| {
                let over = transition.timeline_range;
                !drawn.iter().any(|drawn| meets(drawn.timeline_range, over))
            });
        }
        self.settle_cut_mattes(&mut scene.lanes);
        let visual = &mut scene.lanes.visual;
        if visual
            .first()
            .is_none_or(|lane| lane.kind != TrackKind::Video || lane.raw.is_some())
        {
            let mut lane = Lane::new(TrackKind::Video, &slot.owners, &scene.path);
            self.mark_sound_owners(&mut lane);
            visual.insert(0, lane);
        }
        for clip in drawn {
            let at = if clip.timeline_range.start().ticks() == start {
                0
            } else {
                visual[0].clips.len()
            };
            visual[0].clips.insert(at, clip);
        }
        visual.retain(|lane| lane.extent().is_some());
    }
}

fn side_windows(
    scene: &Scene,
    into: Option<TimeRange>,
    out: Option<TimeRange>,
) -> (Option<TimeRange>, Option<TimeRange>) {
    let lanes = &scene.lanes.visual;
    let node = range(scene.node.start, scene.node.start + scene.node.len);
    let grow = |window: TimeRange| {
        let window = grown(lanes, window);
        if repeats_past(lanes, window) {
            node
        } else {
            window
        }
    };
    match (into.map(grow), out.map(grow)) {
        (Some(a), Some(b)) if meets(a, b) => (Some(node), Some(node)),
        windows => windows,
    }
}

fn mattes_of(lanes: &[Lane]) -> HashSet<&ClipId> {
    let clips = lanes.iter().flat_map(|lane| &lane.clips);
    clips
        .filter_map(|clip| clip.matte.as_ref().map(|matte| &matte.source))
        .collect()
}

fn cued(lanes: &[Lane], window: TimeRange) -> bool {
    let captions = lanes.iter().filter_map(|lane| lane.captions.as_ref());
    captions
        .flat_map(|captions| &captions.cues)
        .any(|cue| meets(cue.timeline_range, window))
}

fn shows(lanes: &[Lane], window: TimeRange) -> bool {
    let mattes = mattes_of(lanes);
    let mut clips = lanes.iter().flat_map(|lane| &lane.clips);
    clips.any(|clip| meets(clip.timeline_range, window) && !mattes.contains(&clip.id))
        || cued(lanes, window)
}

fn grown(lanes: &[Lane], mut window: TimeRange) -> TimeRange {
    loop {
        let (mut from, mut to) = (window.start(), window.end());
        for transition in lanes.iter().flat_map(|lane| &lane.transitions) {
            if meets(transition.timeline_range, window) {
                from = from.min(transition.timeline_range.start());
                to = to.max(transition.timeline_range.end());
            }
        }
        let wider = range(from.ticks(), to.ticks());
        if wider == window {
            return window;
        }
        window = wider;
    }
}

fn repeats_past(lanes: &[Lane], window: TimeRange) -> bool {
    let clips = || lanes.iter().flat_map(|lane| &lane.clips);
    let transitions = lanes.iter().flat_map(|lane| &lane.transitions);
    let named = transitions
        .flat_map(|transition| [&transition.from_clip, &transition.to_clip])
        .chain(mattes_of(lanes))
        .collect::<HashSet<_>>();
    clips().any(|clip| {
        matches!(clip.time_map, TimeMap::Loop { .. })
            && named.contains(&clip.id)
            && meets(clip.timeline_range, window)
            && clip.timeline_range.end() > window.end()
    })
}

fn fade_layers(lanes: &mut Lanes, window: TimeRange, transition: &Transition, opacity: [f32; 2]) {
    let ramp = Ramp::fade(
        transition
            .easing
            .as_ref()
            .unwrap_or(&alpha2_model::Easing::Linear),
        window,
        opacity,
    );
    let mattes = mattes_of(&lanes.visual)
        .into_iter()
        .cloned()
        .collect::<HashSet<_>>();
    let clips = lanes.visual.iter_mut().flat_map(|lane| &mut lane.clips);
    for clip in clips {
        if meets(clip.timeline_range, window) && !mattes.contains(&clip.id) {
            clip.visual.opacity = ramp.faded(&clip.visual.opacity);
        }
    }
}
