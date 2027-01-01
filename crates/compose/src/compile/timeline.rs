use std::collections::{BTreeMap, HashSet};

use alpha2_model::{Clip, ClipEffect, ClipId, ClipTransition, TimeMap, Vec2};
use alpha2_time::{MediaTime, TimeRange};

use crate::ComposeError;
use crate::lower::{
    AnimPrim, Content, GridLayout, Head, Prim, SequencePrim, StackPrim, VideoContent, Visual,
    add_ticks, ticks_scaled,
};
use crate::spec::{GridLength, Transition, WhenLong, WhenShort};

use super::join::{Span, is_inverted};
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
        let Some(placed) = self.place_cell(child, area, parent)? else {
            return Ok(None);
        };
        let makes_layers_over_time = matches!(
            child,
            Prim::Sequence(_) | Prim::Captions(_) | Prim::Audio(_)
        );
        let has_ended = placed.start + placed.own < area.start + area.own;
        Ok(Some(if makes_layers_over_time && has_ended {
            Slot {
                len: placed.own,
                hold: Hold::None,
                ..placed
            }
        } else {
            placed
        }))
    }

    fn place_cell(
        &mut self,
        child: &Prim,
        area: &Slot,
        parent: &str,
    ) -> Result<Option<Slot>, ComposeError> {
        let at = child.head().at.unwrap_or(0);
        if at >= area.own {
            self.warn_starts_after_end(&child.head().path, parent);
            return Ok(None);
        }
        let remaining = area.own - at;
        let own = match self.length(child)? {
            Length::Fixed(ticks) => ticks.min(remaining),
            Length::Flexible(_) => remaining,
        };
        let len = if area.hold == Hold::None {
            own
        } else {
            area.len - at
        };
        Ok(Some(Slot {
            start: area.start + at,
            len,
            own,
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
        if slot.len <= 0 || slot.own <= 0 {
            return Ok(());
        }
        add_ticks(slot.start, slot.len, &prim.head().path)?;
        let draws_in_its_area = !matches!(prim, Prim::Audio(_) | Prim::Captions(_) | Prim::Raw(..));
        if draws_in_its_area && (slot.rect.width < 1.0 || slot.rect.height < 1.0) {
            return self.emit_sound_alone(prim, slot, out);
        }
        let mut slot = slot.clone();
        slot.owners.extend(prim.head().id.clone());
        let pivot = self.shared_pivot(prim, slot.rect)?;
        self.resolve_motion(prim.head(), pivot, &mut slot);
        self.here.push(prim.head().path.clone());
        let emitted = if slot.own < slot.len && repeats_whole(prim, &slot) {
            self.emit_passes(prim, &slot, out)
        } else {
            self.emit_prim(prim, &slot, out)
        };
        self.here.pop();
        emitted
    }

    fn emit_sound_alone(
        &mut self,
        prim: &Prim,
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let code = &crate::diagnose::LINT_EMPTY_AREA;
        let path = &prim.head().path;
        let mut warned = self.warnings.iter();
        if !warned.any(|warning| warning.code.name == code.name && warning.path == *path) {
            let Rect { width, height, .. } = slot.rect;
            let message = format!("its area is {width} x {height} px, so nothing of it is shown");
            self.warn(code, path, message);
        }
        let drawn_elsewhere = Slot {
            rect: self.canvas_rect(),
            ..slot.clone()
        };
        let mut lanes = Lanes::default();
        self.emit(prim, &drawn_elsewhere, &mut lanes)?;
        let mut heard = Lanes::default();
        self.move_sound(&lanes, 0, &mut heard);
        for lane in &mut heard.audio {
            self.mark_sound_owners(lane);
        }
        out.audio.extend(heard.audio);
        Ok(())
    }

    fn shared_pivot(&self, prim: &Prim, rect: Rect) -> Result<Option<Vec2>, ComposeError> {
        let inset = match prim {
            Prim::Sequence(_) | Prim::Captions(_) => [0.0; 4],
            Prim::Stack(stack) => stack.inset,
            Prim::Coverage(coverage) => coverage.inset,
            Prim::Box(node) => node.inset,
            Prim::Visual(_)
            | Prim::Group(_)
            | Prim::Adjustment(_)
            | Prim::Audio(_)
            | Prim::Raw(..) => return Ok(None),
        };
        let area = rect.inset(inset, &prim.head().path)?;
        Ok(Some(area.center(self.canvas_px())))
    }

    fn emit_passes(
        &mut self,
        prim: &Prim,
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let end = slot.start + slot.len;
        let mut lanes = Lanes::default();
        let mut start = slot.start;
        for pass in 0.. {
            if start >= end {
                break;
            }
            let whole = Slot {
                start,
                len: slot.own,
                ..slot.clone()
            };
            let warned = self.warnings.len();
            let mut fresh = Lanes::default();
            self.emit_prim(prim, &whole, &mut fresh)?;
            if pass > 0 {
                self.warnings.truncate(warned);
            }
            if start + slot.own > end {
                self.cut_lanes(&mut fresh, (start, end));
            }
            lanes.share(fresh);
            check_lanes(&lanes, &prim.head().path, &format!("pass {pass}"))?;
            start += slot.own;
        }
        out.stack(lanes);
        Ok(())
    }

    fn cut_lanes(&mut self, lanes: &mut Lanes, (start, end): (i64, i64)) {
        let inside = |given: TimeRange| {
            let (from, to) = (
                given.start().ticks().max(start),
                given.end().ticks().min(end),
            );
            (from < to).then(|| range(from, to))
        };
        for lane in lanes.visual.iter_mut().chain(&mut lanes.audio) {
            lane.clips = std::mem::take(&mut lane.clips)
                .iter()
                .flat_map(|clip| self.clip_window(clip, range(start, end)))
                .collect();
            lane.transitions.retain_mut(|transition| {
                let kept = inside(transition.timeline_range);
                transition.timeline_range = kept.unwrap_or(transition.timeline_range);
                kept.is_some()
            });
            if let Some(captions) = &mut lane.captions {
                captions.cues.retain_mut(|cue| {
                    let kept = inside(cue.timeline_range);
                    cue.timeline_range = kept.unwrap_or(cue.timeline_range);
                    crate::lower::clip_runs(cue);
                    kept.is_some()
                });
            }
        }
        self.settle_cut_mattes(lanes);
        for lanes in [&mut lanes.visual, &mut lanes.audio] {
            lanes.retain(|lane| lane.extent().is_some());
        }
    }

    pub(super) fn settle_cut_mattes(&mut self, lanes: &mut Lanes) {
        let clips = || lanes.visual.iter().flat_map(|lane| &lane.clips);
        if clips().all(|clip| clip.matte.is_none()) {
            return;
        }
        let kept = clips().map(|clip| clip.id.clone()).collect::<HashSet<_>>();
        let mut hidden = Lanes::default();
        for lane in &mut lanes.visual {
            let mut shown = Vec::with_capacity(lane.clips.len());
            let mut heard = Lane::new(lane.kind, &lane.owners, &lane.path);
            for mut clip in std::mem::take(&mut lane.clips) {
                match &clip.matte {
                    Some(matte) if !kept.contains(&matte.source) => {
                        if is_inverted(matte.mode) {
                            clip.matte = None;
                            shown.push(clip);
                        } else {
                            heard.clips.push(clip);
                        }
                    }
                    _ => shown.push(clip),
                }
            }
            lane.clips = shown;
            hidden.visual.push(heard);
        }
        self.move_sound(&hidden, 0, lanes);
    }

    fn clip_window(&mut self, clip: &Clip, window: TimeRange) -> Vec<Clip> {
        let settings = self.settings.clone();
        alpha2_eval::edit::clip_window(clip, window, &settings, || self.clip_id())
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
            Prim::Captions(captions) => {
                self.emit_captions(captions, slot, out);
                Ok(())
            }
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
    /// over the slot, their scales about `pivot`.
    pub(super) fn resolve_motion(&mut self, head: &Head, pivot: Option<Vec2>, slot: &mut Slot) {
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
                slot.motions
                    .push(Ramp::enter(&preset, from, entered, pivot));
            }
            if let Some(preset) = motion.exit {
                let from = (end - preset.duration).max(start);
                trimmed |= from < entered || end - preset.duration < start;
                slot.motions.push(Ramp::exit(&preset, from, end, pivot));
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
        let end = slot.start + slot.own;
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
            let own = length.min(end - start);
            let is_last = index + 1 == sequence.children.len() || start + length - overlap >= end;
            let len = if is_last && slot.hold == Hold::Freeze {
                slot.start + slot.len - start
            } else {
                own
            };
            let single = matches!(child, Prim::Visual(_));
            let transition = sequence.transition.as_ref().filter(|_| joined);
            let mut engine_transition = joined && single && outgoing.is_some();
            if let Some(transition) = transition
                && is_crossfade(transition)
                && let Some(out) = &outgoing
            {
                let first = edge_clip_lengths(child, own, len).map_or(len, |(first, _)| first);
                let short_out =
                    out.reaches_its_end && out.last_clip_len < overlap.min(out.node.len);
                engine_transition &= !short_out && first >= overlap.min(len);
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
                own,
                ramp: (joined && !engine_transition).then_some((start, overlap)),
                hold: if len > own { Hold::Freeze } else { Hold::None },
                ..slot.clone()
            };
            self.emit(child, &child_slot, &mut fresh)?;
            // Compose crosses the two sides' sound over the transition at a join.
            let followed = overlap > 0 && !is_last;
            self.fade_join(
                &mut fresh,
                (start, start + len),
                if joined { overlap } else { 0 },
                if followed { overlap } else { 0 },
            );
            for lane in fresh.visual.iter_mut().chain(&mut fresh.audio) {
                self.mark_sound_owners(lane);
            }
            let mut first_clip = 0;
            let made = fresh.visual.first().map_or(0, |lane| lane.clips.len());
            let placed = if engine_transition {
                let from = outgoing.take().expect("a transition follows a picture");
                let crossed = range(start, (start + overlap).min(end));
                let mut visual = std::mem::take(&mut fresh.visual).into_iter();
                let mut incoming = visual.next().expect("a picture makes one lane");
                let node = Span { start, len };
                let to = self.one_side(&mut incoming, 0, node, crossed, &mut fresh.audio);
                let before = &mut lanes.visual[from.lane];
                let from_clip = self.one_side(
                    before,
                    from.first_clip,
                    from.node,
                    crossed,
                    &mut fresh.audio,
                );
                let (Some(from_clip), Some(to)) = (from_clip, to) else {
                    let kind = &transition.expect("joined").kind;
                    return Err(ComposeError::new(
                        &child.head().path,
                        format!(
                            "a {kind} transition joins two pictures of their own, and this one or \
                             the one before it changes what is under it"
                        ),
                    ));
                };
                if !before.keys_the_same_duckers(&incoming) {
                    self.take_sound_out(before, &mut fresh.audio);
                    self.take_sound_out(&mut incoming, &mut fresh.audio);
                }
                first_clip = lanes.visual[from.lane].clips.len();
                lanes.visual[from.lane].absorb(incoming);
                let transition = transition.expect("joined");
                lanes.visual[from.lane].transitions.push(ClipTransition {
                    from_clip,
                    to_clip: to,
                    timeline_range: crossed,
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
            check_lanes(&lanes, &sequence.head.path, &format!("child {index}"))?;
            outgoing = match (single, placed.first()) {
                (true, Some(&lane)) => {
                    let clips = &lanes.visual[lane].clips;
                    if !engine_transition {
                        first_clip = clips.len() - made;
                    }
                    clips.last().map(|clip| {
                        let (from, to) = (clip.timeline_range.start(), clip.timeline_range.end());
                        Outgoing {
                            lane,
                            first_clip,
                            node: Span { start, len },
                            last_clip_len: to.ticks() - from.ticks(),
                            reaches_its_end: to.ticks() == start + len,
                        }
                    })
                }
                _ => None,
            };
            prior = Some((start, length, &child.head().path, joined));
            cursor = start + length;
        }
        out.stack(lanes);
        Ok(())
    }

    fn one_side(
        &mut self,
        lane: &mut Lane,
        first: usize,
        node: Span,
        window: TimeRange,
        audio: &mut Vec<Lane>,
    ) -> Option<ClipId> {
        let mut own = Lane {
            clips: lane.clips.split_off(first),
            ..Lane::new(lane.kind, &lane.owners, &lane.path)
        };
        let covers = |clip: &&Clip| {
            clip.timeline_range.start() <= window.start()
                && clip.timeline_range.end() >= window.end()
        };
        if let Some(clip) = own.clips.iter().find(covers) {
            let id = clip.id.clone();
            lane.clips.extend(own.clips);
            return Some(id);
        }
        let shown = self.join_side(std::slice::from_ref(&own), node, window)?;
        let is_cut = |clip: &&Clip| {
            clip.timeline_range.start() < window.end() && clip.timeline_range.end() > window.start()
        };
        if own
            .clips
            .iter()
            .filter(is_cut)
            .any(|clip| self.sounds(clip))
        {
            self.take_sound_out(&mut own, audio);
        }
        let id = shown.id.clone();
        let node_range = range(node.start, node.start + node.len);
        let before = range(node_range.start().ticks(), window.start().ticks());
        let after = range(window.end().ticks(), node_range.end().ticks());
        for clip in &own.clips {
            lane.clips.extend(self.clip_window(clip, before));
        }
        lane.clips.push(shown);
        for clip in &own.clips {
            let mut rest = self.clip_window(clip, after);
            if clip.timeline_range.start() < window.start()
                && let Some(part) = rest.first_mut()
            {
                part.id = self.clip_id();
            }
            lane.clips.extend(rest);
        }
        self.mark_sound_owners(lane);
        Some(id)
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
            GridLength::Shortest => slot.hold,
            GridLength::LongestFreeze => Hold::Freeze,
            GridLength::LongestLoop => Hold::Loop,
        });
        for (index, child) in stack.children.iter().enumerate() {
            area.rect = cells.as_ref().map_or(rect, |cells| cells[index]);
            let placed = if stack.grid.is_some() {
                self.place_cell(child, &area, "its parent")?
            } else {
                self.place(child, &area, "its parent")?
            };
            let Some(placed) = placed else {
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

/// Refuses a lane of `lanes` that holds more clips, transitions or cues than a track does, at
/// `path`, once `placed` is.
fn check_lanes(lanes: &Lanes, path: &str, placed: &str) -> Result<(), ComposeError> {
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
            (cues, "caption cues", alpha2_model::MAX_CAPTION_FILE_CUES),
        ] {
            if count > most {
                return Err(ComposeError::new(
                    path,
                    format!(
                        "with {placed} one of its tracks holds {count} {what}, and a track \
                         holds at most {most}"
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// A sequence child that is one picture, which a transition out of it starts on.
struct Outgoing {
    lane: usize,
    first_clip: usize,
    node: Span,
    last_clip_len: i64,
    reaches_its_end: bool,
}

fn edge_clip_lengths(prim: &Prim, own: i64, len: i64) -> Option<(i64, i64)> {
    let Prim::Visual(visual) = prim else {
        return None;
    };
    Some(match &visual.content {
        Content::Video(video) => {
            match video_plan(video, &visual.head.path, Hold::None, own, len).ok()? {
                VideoPlan::Play { play, freeze: true } => (play, len - play),
                VideoPlan::Play { play, .. } => (play, play),
                VideoPlan::Stretch { to, freeze: true } => (to, len - to),
                VideoPlan::Stretch { .. } | VideoPlan::Loop { .. } => (len, len),
            }
        }
        _ => (len, len),
    })
}

/// The clips a video becomes in a slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum VideoPlan {
    /// One clip whose whole source range fills `to` ticks at another speed, then a held last frame
    /// to the slot's end if `freeze`.
    Stretch { to: i64, freeze: bool },
    /// One clip that repeats the source range up to `source_end`.
    Loop { source_end: i64 },
    /// One clip that plays `play` ticks, then a held last frame to the slot's end if `freeze`.
    Play { play: i64, freeze: bool },
}

fn after_its_end(video: &VideoContent, hold: Hold) -> WhenShort {
    match video.when_short {
        Some(policy @ (WhenShort::Freeze | WhenShort::Loop | WhenShort::Blank)) => policy,
        Some(WhenShort::Stretch | WhenShort::Error) | None => match hold {
            Hold::Loop => WhenShort::Loop,
            Hold::Freeze | Hold::None => WhenShort::Freeze,
        },
    }
}

fn hinders_a_loop_clip(video: &VideoContent) -> Option<(&'static str, &'static str)> {
    #[allow(clippy::float_cmp)]
    let sped = video.speed != 1.0;
    if sped {
        Some(("speed", "plays at speed 1"))
    } else if !video.speed_points.is_empty() {
        Some(("speed_points", "plays at speed 1"))
    } else if video.reverse {
        Some(("reverse", "plays forward"))
    } else if video.pitch_cents != 0.0 {
        Some(("pitch_cents", "keeps its pitch"))
    } else {
        None
    }
}

/// How `video` fills a slot `len` long, of which its node plays `own`, under `hold`, or why it
/// refuses to.
pub(super) fn video_plan(
    video: &VideoContent,
    path: &str,
    hold: Hold,
    own: i64,
    len: i64,
) -> Result<VideoPlan, ComposeError> {
    let natural = video.natural();
    let cut = own < natural;
    let rest = after_its_end(video, hold);
    let refuse = |what: &str| {
        ComposeError::new(
            path,
            format!("the video is {what} than its node, and it says to refuse that"),
        )
    };
    if !cut && len > natural && !video.looped && video.when_short == Some(WhenShort::Error) {
        return Err(refuse("shorter"));
    }
    if cut && video.when_long == WhenLong::Error {
        return Err(refuse("longer"));
    }
    if !video.looped {
        if !cut && len > natural && video.when_short == Some(WhenShort::Stretch) {
            return Ok(VideoPlan::Stretch {
                to: len,
                freeze: false,
            });
        }
        if cut && video.when_long == WhenLong::Stretch {
            return Ok(VideoPlan::Stretch {
                to: own,
                freeze: len > own && rest == WhenShort::Freeze,
            });
        }
    }
    let play = own.min(natural);
    if video.looped || (rest == WhenShort::Loop && len > play) {
        if let Some((field, does)) = hinders_a_loop_clip(video) {
            return Err(ComposeError::new(
                &format!("{path}.{field}"),
                format!("a video that loops (loop, when_short loop or a longest_loop grid) {does}"),
            ));
        }
        return Ok(VideoPlan::Loop {
            source_end: if cut && !video.looped {
                video.trim_start + own
            } else {
                video.trim_end
            },
        });
    }
    Ok(VideoPlan::Play {
        play,
        freeze: rest == WhenShort::Freeze && len > play,
    })
}

fn repeats_whole(prim: &Prim, slot: &Slot) -> bool {
    match prim {
        Prim::Visual(visual) => match &visual.content {
            Content::Video(video) => {
                !video.looped
                    && after_its_end(video, slot.hold) == WhenShort::Loop
                    && slot.own < video.natural()
                    && (hinders_a_loop_clip(video).is_some()
                        || video.when_long == WhenLong::Stretch)
            }
            _ => slot.hold == Hold::Loop && changes_over_time(visual),
        },
        Prim::Raw(..) => false,
        _ => slot.hold == Hold::Loop && !goes_on_by_layers(prim, slot.own),
    }
}

fn goes_on_by_layers(prim: &Prim, own: i64) -> bool {
    let Prim::Stack(stack) = prim else {
        return false;
    };
    stack.head.stagger == 0
        && stack.children.iter().all(|child| {
            let head = child.head();
            if head.at.is_some_and(|at| at > 0) || head.motion.is_some() {
                return false;
            }
            match child {
                Prim::Stack(_) => goes_on_by_layers(child, own),
                Prim::Visual(visual) => match &visual.content {
                    Content::Video(video) => {
                        let lasts = head.duration.unwrap_or_else(|| video.natural()).min(own);
                        video.looped
                            || (after_its_end(video, Hold::Loop) == WhenShort::Loop
                                && lasts == own.min(video.natural())
                                && lasts == own
                                && hinders_a_loop_clip(video).is_none()
                                && !(own < video.natural() && video.when_long == WhenLong::Stretch))
                    }
                    _ => {
                        head.duration.is_none_or(|duration| duration >= own)
                            && !changes_over_time(visual)
                    }
                },
                _ => false,
            }
        })
}

fn changes_over_time(visual: &Visual) -> bool {
    let keyed = |anim: &AnimPrim<f32>| matches!(anim, AnimPrim::Keys(..));
    visual.zoom.as_ref().is_some_and(keyed)
        || match &visual.content {
            Content::Text(text) => text.reveal.is_some(),
            Content::Color(_) | Content::Image { .. } => false,
            Content::Generator(generator) => generator
                .params
                .values()
                .any(|param| matches!(param, AnimPrim::Keys(..))),
            Content::Shape(shape) => shape.is_keyed(),
            Content::Layout(root, inputs) => {
                !inputs.is_empty()
                    || serde_json::to_string(root).is_ok_and(|text| text.contains("\"keyframes\""))
            }
            Content::Video(_) | Content::Counter(_) => true,
        }
}

pub(super) fn played_range(
    video: &VideoContent,
    path: &str,
    start: i64,
    play: i64,
) -> Result<(TimeRange, TimeMap, i64), ComposeError> {
    let (first, end) = (video.trim_start, video.trim_end);
    let last_frame = (end - video.frame_ticks).max(first);
    let cut = play < video.natural();
    if video.reverse {
        let from = (end - ticks_scaled(play, video.speed)).clamp(first, end - 1);
        let held = if cut { from } else { first };
        return Ok((range(from, end), TimeMap::Reverse, held));
    }
    if video.speed_points.is_empty() {
        let to = (first + ticks_scaled(play, video.speed)).min(end);
        let held = if cut {
            (to - video.frame_ticks).max(first)
        } else {
            last_frame
        };
        return Ok((range(first, to.max(first + 1)), TimeMap::Forward, held));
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
    let held = if cut { reached - 1 } else { reached };
    Ok((
        range(first, reached.max(first + 1)),
        time_map,
        held.min(last_frame).max(first),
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
