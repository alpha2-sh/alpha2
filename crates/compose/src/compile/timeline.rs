use std::collections::BTreeMap;

use alpha2_model::{ClipEffect, ClipId, ClipTransition, TimeMap};
use alpha2_time::{MediaTime, TimeRange};

use crate::ComposeError;
use crate::lower::{
    Content, GridLayout, Head, Prim, SequencePrim, StackPrim, VideoContent, add_ticks, ticks_scaled,
};
use crate::spec::{GridLength, Transition, WhenLong, WhenShort};

use super::layout::box_prims;
use super::motion::Ramp;
use super::{Context, Hold, Lane, Lanes, Length, Rect, Slot, range, seconds};

impl Context<'_> {
    /// `prim`'s own length, or the one it takes by default, refused at its path past the latest
    /// time a project holds.
    pub(super) fn length(&self, prim: &Prim) -> Result<Length, ComposeError> {
        let length = self.own_length(prim)?;
        if length.resolve() > alpha2_time::MAX_SERIALIZED_TICKS {
            return Err(ComposeError::new(
                &prim.head().path,
                format!("it lasts past {}", crate::lower::latest_time()),
            ));
        }
        Ok(length)
    }

    fn own_length(&self, prim: &Prim) -> Result<Length, ComposeError> {
        if let Some(duration) = prim.head().duration {
            return Ok(Length::Fixed(duration));
        }
        Ok(match prim {
            Prim::Sequence(sequence) => {
                let overlap = sequence.transition.as_ref().map_or(0, transition_ticks);
                let mut total = 0_i64;
                for (index, child) in sequence.children.iter().enumerate() {
                    let length =
                        self.length(child)?.resolve() - if index > 0 { overlap } else { 0 };
                    total = add_ticks(total, length, &sequence.head.path)?;
                }
                Length::Fixed(total.max(0))
            }
            Prim::Stack(stack) => self.stack_length(stack)?,
            Prim::Group(group) => self.stack_length(&group.stack)?,
            Prim::Adjustment(_) => {
                Length::Flexible(crate::lower::seconds_to_ticks(self.theme.text_seconds))
            }
            Prim::Coverage(coverage) => self.end_in_parent(&coverage.content)?,
            Prim::Box(node) => self.stack_length(&StackPrim {
                head: Head::default(),
                children: box_prims(&node.tree),
                inset: [0.0; 4],
                grid: None,
            })?,
            Prim::Visual(visual) => match &visual.content {
                Content::Video(video) if video.looped => Length::Flexible(video.natural()),
                Content::Video(video) => Length::Fixed(video.natural()),
                Content::Image { .. } => {
                    Length::Flexible(crate::lower::seconds_to_ticks(self.theme.still_seconds))
                }
                Content::Text(_)
                | Content::Color(_)
                | Content::Generator(_)
                | Content::Shape(_)
                | Content::Layout(..)
                | Content::Counter(_) => {
                    Length::Flexible(crate::lower::seconds_to_ticks(self.theme.text_seconds))
                }
            },
            Prim::Captions(captions) => Length::Fixed(
                captions
                    .cues
                    .iter()
                    .map(|cue| cue.timeline_range.end().ticks())
                    .max()
                    .unwrap_or(0),
            ),
            Prim::Audio(audio) if audio.looped => {
                Length::Flexible(audio.trim_end - audio.trim_start)
            }
            Prim::Audio(audio) => Length::Fixed(audio.trim_end - audio.trim_start),
            Prim::Raw(..) => Length::Flexible(0),
        })
    }

    pub(super) fn end_in_parent(&self, child: &Prim) -> Result<Length, ComposeError> {
        let head = child.head();
        let end = |ticks| add_ticks(head.at.unwrap_or(0), ticks, &head.path);
        Ok(match self.length(child)? {
            Length::Fixed(ticks) => Length::Fixed(end(ticks)?),
            Length::Flexible(ticks) => Length::Flexible(end(ticks)?),
        })
    }

    /// A stack's own length, or the one it takes by default.
    fn stack_length(&self, stack: &StackPrim) -> Result<Length, ComposeError> {
        let mut lengths = Vec::with_capacity(stack.children.len());
        for child in &stack.children {
            let end = self.end_in_parent(child)?;
            lengths.push((end.resolve(), matches!(end, Length::Fixed(_))));
        }
        let fixed = lengths
            .iter()
            .filter(|(_, fixed)| *fixed)
            .map(|(end, _)| *end);
        let shortest = matches!(
            stack.grid,
            Some(GridLayout {
                length: GridLength::Shortest,
                ..
            })
        );
        let fixed = if shortest { fixed.min() } else { fixed.max() };
        Ok(fixed.map_or_else(
            || Length::Flexible(lengths.iter().map(|(end, _)| *end).max().unwrap_or(0)),
            Length::Fixed,
        ))
    }

    pub(super) fn place(
        &mut self,
        child: &Prim,
        area: &Slot,
        parent: &str,
    ) -> Result<Option<Slot>, ComposeError> {
        let at = child.head().at.unwrap_or(0);
        if at >= area.len {
            self.warn_starts_after_end(&child.head().path, parent);
            return Ok(None);
        }
        let remaining = area.len - at;
        let len = match self.length(child)? {
            Length::Fixed(ticks) if area.hold == Hold::None => ticks.min(remaining),
            Length::Fixed(_) | Length::Flexible(_) => remaining,
        };
        Ok(Some(Slot {
            start: area.start + at,
            len,
            ..area.clone()
        }))
    }

    fn warn_starts_after_end(&mut self, path: &str, parent: &str) {
        self.warn(
            &crate::diagnose::LINT_STARTS_AFTER_END,
            path,
            format!("it starts after {parent} ends, so it is not shown"),
        );
    }

    /// Places `prim` in `slot`, adding its lanes to `out`.
    pub(super) fn emit(
        &mut self,
        prim: &Prim,
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        if slot.len <= 0 {
            return Ok(());
        }
        add_ticks(slot.start, slot.len, &prim.head().path)?;
        let mut slot = slot.clone();
        slot.owners.extend(prim.head().id.clone());
        self.resolve_motion(prim.head(), &mut slot);
        self.here.push(prim.head().path.clone());
        let emitted = self.emit_prim(prim, &slot, out);
        self.here.pop();
        emitted
    }

    fn emit_prim(&mut self, prim: &Prim, slot: &Slot, out: &mut Lanes) -> Result<(), ComposeError> {
        match prim {
            Prim::Sequence(sequence) => self.emit_sequence(sequence, slot, out),
            Prim::Stack(stack) => self.emit_stack(stack, slot, out),
            Prim::Group(group) => self.emit_group(group, slot, out),
            Prim::Adjustment(adjustment) => self.emit_adjustment(adjustment, slot, Vec::new(), out),
            Prim::Coverage(coverage) => self.emit_coverage(coverage, slot, out),
            Prim::Box(node) => self.emit_box(node, slot, out),
            Prim::Visual(visual) => self.emit_visual(visual, slot, out),
            Prim::Captions(captions) => self.emit_captions(captions, slot, out),
            Prim::Audio(audio) => {
                self.emit_audio(audio, slot, out);
                Ok(())
            }
            Prim::Raw(head, _) => Err(ComposeError::new(
                &head.path,
                "a raw fragment keeps its own times, so it goes in `overlays`",
            )),
        }
    }

    /// Adds the node's entrance and exit (and a staggered parent's) to `slot.motions`, timed
    /// over the slot.
    pub(super) fn resolve_motion(&mut self, head: &Head, slot: &mut Slot) {
        let mut motions = std::mem::take(&mut slot.pending);
        if head.stagger == 0 {
            motions.extend(head.motion.as_deref().cloned());
        }
        let (start, end) = (slot.start, slot.start + slot.len);
        let mut trimmed = false;
        let mut never_enters = false;
        for motion in motions {
            let mut entered = start;
            if let Some(preset) = motion.enter {
                let from = start.saturating_add(slot.delay).min(end);
                entered = (from + preset.duration).min(end);
                trimmed |= from + preset.duration > end;
                never_enters |= from == end;
                slot.motions.push(Ramp::enter(&preset, from, entered));
            }
            if let Some(preset) = motion.exit {
                let from = (end - preset.duration).max(start);
                trimmed |= from < entered || end - preset.duration < start;
                slot.motions.push(Ramp::exit(&preset, from, end));
            }
        }
        let turn = start.saturating_add(std::mem::take(&mut slot.delay));
        if never_enters {
            self.warn(
                &crate::diagnose::LINT_OVERLAPPING_MOTIONS,
                &head.path,
                format!(
                    "its entrance would start at {} s, when it has ended, so it never comes in",
                    seconds(turn)
                ),
            );
        } else if trimmed {
            self.warn(
                &crate::diagnose::LINT_OVERLAPPING_MOTIONS,
                &head.path,
                "it is shorter than its entrance and exit, so they overlap or are cut short",
            );
        }
    }

    #[allow(clippy::too_many_lines)]
    #[inline(never)]
    fn emit_sequence(
        &mut self,
        sequence: &SequencePrim,
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let mut lanes = Lanes::default();
        let end = slot.start + slot.len;
        let overlap = sequence.transition.as_ref().map_or(0, transition_ticks);
        let mut cursor = slot.start;
        // The previous child's last clip, when the child was one picture.
        let mut outgoing: Option<Outgoing> = None;
        // The previous child's start, length and path, and whether a transition led into it.
        let mut prior: Option<(i64, i64, &str, bool)> = None;
        for (index, child) in sequence.children.iter().enumerate() {
            let length = self.length(child)?.resolve();
            let joined = index > 0 && overlap > 0;
            if joined
                && let Some((_, prior_length, prior_path, _)) = prior
                && prior_length < overlap
            {
                return Err(ComposeError::new(
                    prior_path,
                    format!(
                        "it is shorter than the {} s transition out of it",
                        seconds(overlap)
                    ),
                ));
            }
            if joined && length < overlap {
                return Err(ComposeError::new(
                    &child.head().path,
                    format!(
                        "it is shorter than the {} s transition into it",
                        seconds(overlap)
                    ),
                ));
            }
            let start = if joined { cursor - overlap } else { cursor };
            if start >= end {
                for late in &sequence.children[index..] {
                    self.warn_starts_after_end(&late.head().path, "its parent");
                }
                break;
            }
            if joined
                && let Some((prior_start, prior_length, prior_path, true)) = prior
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
            let len = length.min(end - start);
            let single = matches!(child, Prim::Visual(_));
            let transition = sequence.transition.as_ref().filter(|_| joined);
            let mut engine_transition = joined && single && outgoing.is_some();
            if engine_transition && let (Some(transition), Some(out)) = (transition, &outgoing) {
                let first = edge_clips(child, len).map_or(len, |(first, _)| first);
                let short_out = out.last < overlap.min(out.len);
                let short_in = first < overlap.min(len);
                if (short_out || short_in) && is_crossfade(transition) {
                    engine_transition = false;
                } else if short_out {
                    return Err(ComposeError::new(
                        &out.path,
                        format!(
                            "its last {} part lasts {} s, shorter than the {} s {} transition out \
                             of it; a crossfade fits, or a longer node",
                            if out.held { "held" } else { "played" },
                            seconds(out.last),
                            seconds(overlap),
                            transition.kind
                        ),
                    ));
                } else if short_in {
                    return Err(ComposeError::new(
                        &child.head().path,
                        format!(
                            "its first part plays {} s, shorter than the {} s {} transition into \
                             it; a crossfade fits, or a longer video",
                            seconds(first),
                            seconds(overlap),
                            transition.kind
                        ),
                    ));
                }
            }
            if let Some(transition) = transition
                && !engine_transition
                && !is_crossfade(transition)
            {
                return Err(ComposeError::new(
                    &child.head().path,
                    format!(
                        "a {} transition joins two single pictures (media, text, color, layout); use crossfade, or none",
                        transition.kind
                    ),
                ));
            }
            let mut fresh = Lanes::default();
            let child_slot = Slot {
                start,
                len,
                ramp: (joined && !engine_transition).then_some((start, overlap)),
                hold: Hold::None,
                ..slot.clone()
            };
            self.emit(child, &child_slot, &mut fresh)?;
            // Compose crosses the two sides' sound over the transition at a join.
            let followed = overlap > 0
                && index + 1 < sequence.children.len()
                && start + length - overlap < end;
            self.fade_join(
                &mut fresh,
                (start, start + len),
                if joined { overlap } else { 0 },
                if followed { overlap } else { 0 },
            );
            for lane in fresh.visual.iter_mut().chain(&mut fresh.audio) {
                self.mark_sound_owners(lane);
            }
            let placed = if engine_transition {
                let from = outgoing.take().expect("a transition follows a picture");
                let mut visual = std::mem::take(&mut fresh.visual).into_iter();
                let mut incoming = visual.next().expect("a picture makes one lane");
                let to = incoming.clips[0].id.clone();
                let before = &mut lanes.visual[from.lane];
                if !before.keys_the_same_duckers(&incoming) {
                    self.take_sound_out(before, &mut fresh.audio);
                    self.take_sound_out(&mut incoming, &mut fresh.audio);
                }
                lanes.visual[from.lane].absorb(incoming);
                let transition = transition.expect("joined");
                lanes.visual[from.lane].transitions.push(ClipTransition {
                    from_clip: from.clip,
                    to_clip: to,
                    timeline_range: range(start, (start + overlap).min(end)),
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
                lanes.share(fresh);
                vec![from.lane]
            } else if joined {
                // A crossfade (not one picture, or a part shorter than the transition) fades the
                // incoming node in over the outgoing one, in lanes above it.
                let first = lanes.visual.len();
                let count = fresh.visual.len();
                lanes.stack(fresh);
                (first..first + count).collect()
            } else {
                lanes.share(fresh)
            };
            check_lanes(&lanes, &sequence.head.path, index)?;
            outgoing = match (single, placed.first()) {
                (true, Some(&lane)) => lanes.visual[lane].clips.last().map(|clip| Outgoing {
                    lane,
                    clip: clip.id.clone(),
                    len,
                    last: clip.timeline_range.end().ticks() - clip.timeline_range.start().ticks(),
                    held: matches!(clip.time_map, TimeMap::Freeze { .. }),
                    path: child.head().path.clone(),
                }),
                _ => None,
            };
            prior = Some((start, length, &child.head().path, joined));
            cursor = start + length;
        }
        out.stack(lanes);
        Ok(())
    }

    fn take_sound_out(&mut self, lane: &mut Lane, audio: &mut Vec<Lane>) {
        let mut moved = Lanes::default();
        let pictures = Lanes {
            visual: vec![lane.clone()],
            audio: Vec::new(),
        };
        self.move_sound(&pictures, 0, &mut moved);
        for clip in &mut lane.clips {
            clip.audio.muted = true;
        }
        self.mark_sound_owners(lane);
        for mut lane in moved.audio {
            self.mark_sound_owners(&mut lane);
            audio.push(lane);
        }
    }

    /// Fades in the sound of every clip of `lanes` that starts at `start` over `fade_in`, and
    /// fades out every one that ends at `end` over `fade_out`, each at most the clip's length.
    /// A clip without fades of its own fades at equal power.
    fn fade_join(&self, lanes: &mut Lanes, (start, end): (i64, i64), fade_in: i64, fade_out: i64) {
        if fade_in == 0 && fade_out == 0 {
            return;
        }
        for clip in lanes
            .visual
            .iter_mut()
            .chain(&mut lanes.audio)
            .filter(|lane| lane.raw.is_none())
            .flat_map(|lane| &mut lane.clips)
        {
            if !self.sounds(clip) || matches!(clip.time_map, TimeMap::Freeze { .. }) {
                continue;
            }
            let (from, to) = (
                clip.timeline_range.start().ticks(),
                clip.timeline_range.end().ticks(),
            );
            let length = to - from;
            let audio = &mut clip.audio;
            let own = audio.fade_in.ticks() > 0 || audio.fade_out.ticks() > 0;
            let mut faded = false;
            if fade_in > 0 && from == start {
                let ticks = audio.fade_in.ticks().max(fade_in.min(length));
                audio.fade_in = MediaTime::from_ticks(ticks);
                faded = true;
            }
            if fade_out > 0 && to == end {
                let ticks = audio.fade_out.ticks().max(fade_out.min(length));
                audio.fade_out = MediaTime::from_ticks(ticks);
                faded = true;
            }
            if faded && !own {
                audio.fade_in_shape = alpha2_model::FadeShape::EqualPower;
                audio.fade_out_shape = alpha2_model::FadeShape::EqualPower;
            }
        }
    }

    pub(super) fn emit_stack(
        &mut self,
        stack: &StackPrim,
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let rect = slot.rect.inset(stack.inset, &stack.head.path)?;
        let cells = stack
            .grid
            .map(|grid| grid_cells(rect, grid, stack.children.len(), &stack.head.path))
            .transpose()?;
        let mut area = slot.clone();
        area.hold = stack.grid.map_or(slot.hold, |grid| match grid.length {
            GridLength::Shortest => Hold::None,
            GridLength::LongestFreeze => Hold::Freeze,
            GridLength::LongestLoop => Hold::Loop,
        });
        for (index, child) in stack.children.iter().enumerate() {
            area.rect = cells.as_ref().map_or(rect, |cells| cells[index]);
            let Some(placed) = self.place(child, &area, "its parent")? else {
                continue;
            };
            let staggered = stack.head.stagger > 0;
            let child_slot = Slot {
                pending: if staggered {
                    stack.head.motion.as_deref().cloned().into_iter().collect()
                } else {
                    Vec::new()
                },
                delay: if staggered {
                    i64::try_from(index)
                        .unwrap_or(i64::MAX)
                        .saturating_mul(stack.head.stagger)
                } else {
                    0
                },
                ..placed
            };
            let mut lanes = Lanes::default();
            self.emit(child, &child_slot, &mut lanes)?;
            out.stack(lanes);
        }
        Ok(())
    }
}

/// Refuses a lane of `lanes` that holds more clips, transitions or cues than a track does, at the
/// sequence's `path`, once child `index` is placed.
fn check_lanes(lanes: &Lanes, path: &str, index: usize) -> Result<(), ComposeError> {
    for lane in lanes.visual.iter().chain(&lanes.audio) {
        let cues = lane
            .captions
            .as_ref()
            .map_or(0, |captions| captions.cues.len());
        for (count, what, most) in [
            (lane.clips.len(), "clips", alpha2_model::MAX_CLIPS_PER_TRACK),
            (
                lane.transitions.len(),
                "transitions",
                alpha2_model::MAX_TRANSITIONS_PER_TRACK,
            ),
            (cues, "caption cues", alpha2_model::MAX_CLIPS_PER_TRACK),
        ] {
            if count > most {
                return Err(ComposeError::new(
                    path,
                    format!(
                        "with child {index} one of its tracks holds {count} {what}, and a track \
                         holds at most {most}"
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// The last clip of a sequence child that is one picture, which a transition out of it starts on.
struct Outgoing {
    lane: usize,
    clip: ClipId,
    len: i64,
    /// The clip's timeline length, and whether it holds a frame.
    last: i64,
    held: bool,
    path: String,
}

/// The timeline lengths of the first and last clip `prim` emits in a slot `len` long, when it
/// is one picture.
fn edge_clips(prim: &Prim, len: i64) -> Option<(i64, i64)> {
    let Prim::Visual(visual) = prim else {
        return None;
    };
    Some(match &visual.content {
        Content::Video(video) => {
            match video_plan(video, &visual.head.path, Hold::None, len).ok()? {
                VideoPlan::Play { play, freeze: true } => (play, len - play),
                VideoPlan::Play { play, .. } => (play, play),
                VideoPlan::Stretch | VideoPlan::Loop => (len, len),
            }
        }
        _ => (len, len),
    })
}

/// The clips a video becomes in a slot `len` long.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum VideoPlan {
    /// One clip whose source range fills the slot at another speed.
    Stretch,
    /// One clip that repeats its source range.
    Loop,
    /// One clip that plays `play` ticks, then a held last frame to the slot's end if `freeze`.
    Play { play: i64, freeze: bool },
}

/// How `video` fills a slot `len` long under `hold`, or why it refuses to.
pub(super) fn video_plan(
    video: &VideoContent,
    path: &str,
    hold: Hold,
    len: i64,
) -> Result<VideoPlan, ComposeError> {
    let natural = video.natural();
    let short = match video.when_short {
        Some(policy) => policy,
        None => match hold {
            Hold::Loop => WhenShort::Loop,
            Hold::Freeze | Hold::None => WhenShort::Freeze,
        },
    };
    let refuse = |what: &str| {
        ComposeError::new(
            path,
            format!("the video is {what} than its node, and it says to refuse that"),
        )
    };
    if len > natural && !video.looped && short == WhenShort::Error {
        return Err(refuse("shorter"));
    }
    if len < natural && video.when_long == WhenLong::Error {
        return Err(refuse("longer"));
    }
    let stretches = !video.looped
        && ((len > natural && short == WhenShort::Stretch)
            || (len < natural && video.when_long == WhenLong::Stretch));
    if stretches {
        return Ok(VideoPlan::Stretch);
    }
    if video.looped || (short == WhenShort::Loop && len > natural) {
        #[allow(clippy::float_cmp)]
        let sped = video.speed != 1.0;
        if sped {
            return Err(ComposeError::new(
                &format!("{path}.speed"),
                "a video that loops (loop, when_short loop or a longest_loop grid) plays at speed 1",
            ));
        }
        if !video.speed_points.is_empty() {
            return Err(ComposeError::new(
                &format!("{path}.speed_points"),
                "a video that loops (loop, when_short loop or a longest_loop grid) plays at speed 1",
            ));
        }
        if video.reverse {
            return Err(ComposeError::new(
                &format!("{path}.reverse"),
                "a video that loops (loop, when_short loop or a longest_loop grid) plays forward",
            ));
        }
        if video.pitch_cents != 0.0 {
            return Err(ComposeError::new(
                &format!("{path}.pitch_cents"),
                "a video that loops (loop, when_short loop or a longest_loop grid) keeps its pitch",
            ));
        }
        return Ok(VideoPlan::Loop);
    }
    let play = len.min(natural);
    Ok(VideoPlan::Play {
        play,
        freeze: short == WhenShort::Freeze && len > play,
    })
}

pub(super) fn played_range(
    video: &VideoContent,
    path: &str,
    start: i64,
    play: i64,
) -> Result<(TimeRange, TimeMap, i64), ComposeError> {
    let (first, end) = (video.trim_start, video.trim_end);
    let last_frame = (end - video.frame_ticks).max(first);
    if video.reverse {
        let from = (end - ticks_scaled(play, video.speed)).clamp(first, end - 1);
        return Ok((range(from, end), TimeMap::Reverse, first));
    }
    if video.speed_points.is_empty() {
        let to = (first + ticks_scaled(play, video.speed)).min(end);
        return Ok((
            range(first, to.max(first + 1)),
            TimeMap::Forward,
            last_frame,
        ));
    }
    let point = |at: i64, speed: f64| alpha2_eval::SpeedPoint {
        time: MediaTime::from_ticks(start + at),
        speed,
    };
    let leaving = video
        .speed_points
        .iter()
        .take_while(|(at, _)| *at == 0)
        .last()
        .unwrap_or(&video.speed_points[0])
        .1;
    let points: Vec<alpha2_eval::SpeedPoint> = std::iter::once(point(0, leaving))
        .chain(
            video
                .speed_points
                .iter()
                .filter(|(at, _)| *at > 0 && *at < play)
                .map(|(at, speed)| point(*at, *speed)),
        )
        .chain([point(play, video.arriving_speed(play))])
        .collect();
    let (time_map, [_, reached]) =
        alpha2_eval::time_curve_from_speeds(MediaTime::from_ticks(first), &points).map_err(
            |error| ComposeError::new(&format!("{path}.speed_points"), error.to_string()),
        )?;
    let reached = reached.ticks();
    if reached > end {
        return Err(ComposeError::new(
            &format!("{path}.speed_points"),
            "the speeds play the whole video in less than one tick",
        ));
    }
    Ok((
        range(first, reached.max(first + 1)),
        time_map,
        reached.min(last_frame).max(first),
    ))
}

fn transition_ticks(transition: &Transition) -> i64 {
    crate::lower::seconds_to_ticks(transition.duration)
}

pub(super) fn is_crossfade(transition: &Transition) -> bool {
    matches!(
        transition.kind.as_str(),
        "crossfade" | "fade" | "alpha2.transition.fade"
    )
}

/// Whether `effect` mixes its two pictures at each pixel's own place and adds nothing, so a
/// matte over each is a matte over the mix.
pub(super) fn coverage_commutes(effect: &ClipEffect) -> bool {
    alpha2_model::builtin_effect(&effect.id).is_some_and(|spec| spec.coverage_commutes)
}

pub(crate) fn transition_effect_id(kind: &str) -> String {
    match kind {
        "crossfade" | "fade" => "alpha2.transition.fade".to_owned(),
        kind if kind.contains('.') => kind.to_owned(),
        kind => format!("alpha2.transition.{kind}"),
    }
}

/// The cells of a grid of `count` children in `rect`, row by row.
#[allow(clippy::cast_precision_loss)]
fn grid_cells(
    rect: Rect,
    grid: GridLayout,
    count: usize,
    path: &str,
) -> Result<Vec<Rect>, ComposeError> {
    let columns = grid.columns.max(1) as usize;
    let rows = count.div_ceil(columns).max(1);
    let width = (rect.width - grid.gap * (columns - 1) as f32) / columns as f32;
    let height = (rect.height - grid.gap * (rows - 1) as f32) / rows as f32;
    if width < 1.0 || height < 1.0 {
        let field = if grid.gap > 0.0 { "gap" } else { "columns" };
        return Err(ComposeError::new(
            &format!("{path}.{field}"),
            format!(
                "{columns} x {rows} cells with {} px between them leave less than a pixel for a \
                 cell of the {} x {} px area",
                grid.gap, rect.width, rect.height
            ),
        ));
    }
    Ok((0..count)
        .map(|index| Rect {
            x: rect.x + (index % columns) as f32 * (width + grid.gap),
            y: rect.y + (index / columns) as f32 * (height + grid.gap),
            width,
            height,
        })
        .collect())
}
