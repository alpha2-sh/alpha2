use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use alpha2_model::{
    AnimatedPoint, Clip, ClipComposition, ClipEffect, ClipId, Composition, CompositionNode,
    Extrapolation, Generator, Interpolation, MediaKind as ModelKind, MediaSource, MergeLayer,
    NodeId, NodeOp, Paint, Rgba, ShapeMask, TimeKeyframe, TimeMap, TimeScale, TrackKind, Vec2,
    VisualProperties,
};
use alpha2_time::{MediaTime, TimeRange};

use crate::ComposeError;
use crate::lower::{
    AdjustmentPrim, AnimPrim, Coverage, CoveragePrim, EffectPrim, GroupPrim, Head, MaskShapePrim,
    Prim, StackPrim,
};

use super::motion::{Opacity, Placement, Ramp, animated, effect_param, keys_fit, windowed};
use super::timeline::coverage_commutes;
use super::visual::still_source;
use super::{Context, Lane, Lanes, Rect, Side, Slot, constant, range};

impl Context<'_> {
    /// Draws a group's children over its own time into one composition, and places that as one
    /// clip with the group's motion and blend mode. Their sound goes on audio lanes.
    pub(super) fn emit_group(
        &mut self,
        group: &GroupPrim,
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let path = group.stack.head.path.clone();
        let len = slot.own;
        let rect = slot.rect.inset(group.stack.inset, &path)?;
        let inner = Slot::whole(len, slot.rect, slot.owners.clone());
        let mut lanes = Lanes::default();
        self.emit_stack(&group.stack, &inner, &mut lanes)?;
        let mut graph = Graph::default();
        let picture = self.group_picture(&mut graph, &lanes, len, &path)?;
        self.move_sound(&lanes, slot.start, out);
        let mut node = picture;
        for effect in &group.effects {
            node = self.group_effect(&mut graph, effect, node, rect, (len, len))?;
        }
        node = graph.add(NodeOp::Transform {
            input: Some(node),
            transform: self.group_transform(group, rect, len),
            motion_blur: group.transform.motion_blur,
        });
        if graph.nodes.len() > alpha2_model::MAX_COMPOSITION_NODES {
            return Err(ComposeError::new(
                &path,
                format!(
                    "it draws its children, effects and masks with {} composition nodes, and a \
                     composition holds at most {}",
                    graph.nodes.len(),
                    alpha2_model::MAX_COMPOSITION_NODES
                ),
            ));
        }
        let id = self.composition_id("group");
        let mut composition = Composition::new(id.clone());
        composition.nodes = graph.nodes;
        composition.output = Some(node);
        self.add_composition(composition);
        let source = self.source_id();
        let mut shown = MediaSource::new(source.clone(), "", ModelKind::Composition);
        shown.composition = Some(id);
        self.add_source(shown);
        let (start, end) = (slot.start, slot.start + slot.len);
        let mut clip = Clip::new(self.clip_id(), source, range(start, end), range(0, len));
        if slot.len > len {
            clip.time_map = self.played_then_held(start, len);
        }
        clip.blend_mode = group.blend;
        let (width, height) = self.canvas_px();
        let anchor = Vec2::new(
            (rect.x + group.transform.anchor[0] * rect.width) / width,
            (rect.y + group.transform.anchor[1] * rect.height) / height,
        );
        clip.visual.position = AnimatedPoint::Constant { value: anchor };
        clip.visual.anchor = anchor;
        let opacity = Opacity {
            base: 1.0,
            start,
            end,
            fade_in: 0,
            fade_out: 0,
            ramp: slot.ramp,
        };
        clip.visual.opacity = opacity.animation(clip.timeline_range);
        if !slot.motions.is_empty() {
            let range = clip.timeline_range;
            self.apply_motion(&mut clip.visual, &opacity, &slot.motions, range);
        }
        let mut lane = Lane::new(TrackKind::Video, &slot.owners, self.here());
        lane.clips.push(clip);
        out.visual.push(lane);
        Ok(())
    }

    fn played_then_held(&self, start: i64, len: i64) -> TimeMap {
        let last = self.last_frame_start(start, len);
        if last == 0 {
            return TimeMap::Freeze {
                source_time: MediaTime::ZERO,
            };
        }
        let key = |ticks: i64| TimeKeyframe {
            time: MediaTime::from_ticks(start + ticks),
            source_time: MediaTime::from_ticks(ticks),
            interpolation: Interpolation::Linear,
        };
        TimeMap::Curve {
            keyframes: vec![key(0), key(last)],
            before: Extrapolation::Hold,
            after: Extrapolation::Hold,
        }
    }

    pub(super) fn emit_adjustment(
        &mut self,
        adjustment: &AdjustmentPrim,
        slot: &Slot,
        masks: Vec<ShapeMask>,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let path = &adjustment.head.path;
        let (start, len) = (slot.start, slot.len);
        let end = start + len;
        let mut graph = Graph::default();
        let picture = graph.add(NodeOp::Clip {});
        let mut node = picture.clone();
        for effect in &adjustment.effects {
            node = self.group_effect(&mut graph, effect, node, slot.rect, (slot.own, len))?;
        }
        let base = match &adjustment.opacity {
            AnimPrim::Value(opacity) => *opacity,
            keys @ AnimPrim::Keys(..) => {
                node = graph.add(NodeOp::KeyMix {
                    backdrop: Some(picture.clone()),
                    input: Some(node),
                    mask: None,
                    opacity: animated(keys, range(0, slot.own)),
                });
                1.0
            }
        };
        let source = self.adjustment_source();
        let mut clip = Clip::new(self.clip_id(), source, range(start, end), range(0, len));
        if node != picture {
            if graph.nodes.len() > alpha2_model::MAX_COMPOSITION_NODES {
                return Err(ComposeError::new(
                    path,
                    format!(
                        "its effects take {} composition nodes, and a composition holds at most {}",
                        graph.nodes.len(),
                        alpha2_model::MAX_COMPOSITION_NODES
                    ),
                ));
            }
            let id = self.composition_id("adjustment");
            let mut composition = Composition::new(id.clone());
            composition.nodes = graph.nodes;
            composition.output = Some(node);
            self.add_composition(composition);
            clip.composition = Some(ClipComposition::new(id));
        }
        clip.blend_mode = adjustment.blend;
        clip.masks = masks;
        let opacity = Opacity {
            base,
            start,
            end,
            fade_in: 0,
            fade_out: 0,
            ramp: slot.ramp,
        };
        clip.visual.opacity = opacity.animation(clip.timeline_range);
        if !slot.motions.is_empty() {
            let range = clip.timeline_range;
            self.apply_motion(&mut clip.visual, &opacity, &slot.motions, range);
        }
        let mut lane = Lane::new(TrackKind::Video, &slot.owners, self.here());
        lane.clips.push(clip);
        out.visual.push(lane);
        Ok(())
    }

    /// Places a matte's or mask's content with every visual clip of it matted by one coverage
    /// clip. Content that layers pictures over each other is first drawn as one picture.
    #[inline(never)]
    pub(super) fn emit_coverage(
        &mut self,
        coverage: &CoveragePrim,
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let path = &coverage.head.path;
        let rect = slot.rect.inset(coverage.inset, path)?;
        let inner = Slot {
            rect,
            ..slot.clone()
        };
        if let Prim::Adjustment(adjustment) = &coverage.content {
            return self.emit_masked_adjustment(coverage, adjustment, &inner, out);
        }
        let content_side = (coverage.number, Side::Content);
        let Some(mut content) =
            self.emit_side(&coverage.content, &inner, content_side, |lanes| {
                Self::takes_one_matte(lanes, path)
            })?
        else {
            return Ok(());
        };
        // Coverage moves with its node but does not fade: the content already does.
        let still = Slot {
            rect,
            ramp: None,
            motions: slot
                .motions
                .iter()
                .map(|ramp| Ramp {
                    opacity: [1.0, 1.0],
                    ..ramp.clone()
                })
                .collect(),
            ..slot.clone()
        };
        let (matte, mode) = match &coverage.by {
            Coverage::Matte { by, mode } => {
                let by_side = (coverage.number, Side::By);
                let Some(mut lanes) =
                    self.emit_side(by, &still, by_side, |lanes| Ok(Self::one_picture(lanes)))?
                else {
                    self.move_sound(&content, 0, out);
                    return Ok(());
                };
                let lane = lanes
                    .visual
                    .iter_mut()
                    .find(|lane| !lane.clips.is_empty())
                    .ok_or_else(|| ComposeError::new(path, "a matte's `by` draws a picture"))?;
                let clip = &mut lane.clips[0];
                clip.audio.muted = true;
                let id = clip.id.clone();
                out.visual.extend(lanes.visual);
                (id, *mode)
            }
            Coverage::Mask(shapes) => {
                let clip = self.emit_mask(shapes, &still, path, out)?;
                (clip, alpha2_model::MatteMode::Alpha)
            }
        };
        for clip in content.visual.iter_mut().flat_map(|lane| &mut lane.clips) {
            if self.is_adjustment(clip) {
                return Err(ComposeError::new(path, ADJUSTMENT_TAKES_NO_MATTE));
            }
            clip.matte = Some(alpha2_model::Matte {
                source: matte.clone(),
                mode,
            });
        }
        out.stack(content);
        Ok(())
    }

    #[inline(never)]
    fn emit_mask(
        &mut self,
        shapes: &[MaskShapePrim],
        still: &Slot,
        path: &str,
        out: &mut Lanes,
    ) -> Result<ClipId, ComposeError> {
        let (start, end) = (still.start, still.start + still.len);
        let source = self.generated_source(Generator::Fill {
            paint: Paint::Solid {
                color: Rgba::new(1.0, 1.0, 1.0, 1.0),
            },
        });
        let mut clip = Clip::new(
            self.clip_id(),
            source,
            range(start, end),
            range(0, still.len),
        );
        clip.masks = self.placed_masks(shapes, still.rect, clip.timeline_range, path)?;
        if !still.motions.is_empty() {
            let opacity = Opacity {
                base: 1.0,
                start,
                end,
                fade_in: 0,
                fade_out: 0,
                ramp: None,
            };
            let whole = clip.timeline_range;
            self.apply_motion(&mut clip.visual, &opacity, &still.motions, whole);
        }
        let id = clip.id.clone();
        let mut lane = Lane::new(TrackKind::Video, &still.owners, self.here());
        lane.clips.push(clip);
        out.visual.push(lane);
        Ok(id)
    }

    fn emit_side(
        &mut self,
        prim: &Prim,
        slot: &Slot,
        side: (u32, Side),
        accepts: impl Fn(&Lanes) -> Result<bool, ComposeError>,
    ) -> Result<Option<Lanes>, ComposeError> {
        let Some(placed) = self.place(prim, slot, "its parent")? else {
            return Ok(None);
        };
        if !self.apart.contains(&side) {
            let mark = self.mark();
            let mut lanes = Lanes::default();
            self.emit(prim, &placed, &mut lanes)?;
            if accepts(&lanes)? {
                return Ok(Some(lanes));
            }
            self.rewind(&mark);
            self.apart.insert(side);
        }
        self.isolate(prim, slot).map(Some)
    }

    #[inline(never)]
    fn emit_masked_adjustment(
        &mut self,
        coverage: &CoveragePrim,
        adjustment: &AdjustmentPrim,
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let path = &coverage.head.path;
        let Coverage::Mask(shapes) = &coverage.by else {
            return Err(ComposeError::new(path, ADJUSTMENT_TAKES_NO_MATTE));
        };
        let whole = range(slot.start, slot.start + slot.len);
        let masks = self.placed_masks(shapes, slot.rect, whole, path)?;
        let Some(mut placed) = self.place(&coverage.content, slot, "its parent")? else {
            return Ok(());
        };
        placed.owners.extend(adjustment.head.id.clone());
        self.resolve_motion(&adjustment.head, None, &mut placed);
        self.here.push(adjustment.head.path.clone());
        let emitted = self.emit_adjustment(adjustment, &placed, masks, out);
        self.here.pop();
        emitted
    }

    fn placed_masks(
        &self,
        shapes: &[MaskShapePrim],
        rect: Rect,
        clip: TimeRange,
        path: &str,
    ) -> Result<Vec<ShapeMask>, ComposeError> {
        let place = Placement::new(rect, self.canvas_px());
        let length = clip.end().ticks() - clip.start().ticks();
        for shape in shapes {
            keys_fit(shape.last_keys(length), clip, path)?;
        }
        Ok(shapes
            .iter()
            .map(|shape| ShapeMask {
                shape: place.geometry(&shape.geometry, clip),
                feather: animated(&shape.feather, clip).map(|feather| place.length(*feather)),
                invert: shape.invert,
                mode: shape.mode,
                fill_rule: alpha2_model::FillRule::default(),
            })
            .collect())
    }

    fn is_adjustment(&self, clip: &Clip) -> bool {
        self.sources
            .get(&clip.source_id)
            .is_some_and(|source| source.kind == ModelKind::Adjustment)
    }

    /// Whether every visual clip of `lanes` can take the same matte with the result the whole
    /// would: pictures one at a time, joined by cuts or crossfades, none matted already.
    fn takes_one_matte(lanes: &Lanes, path: &str) -> Result<bool, ComposeError> {
        if lanes
            .visual
            .iter()
            .any(|lane| lane.captions.is_some() || lane.raw.is_some())
        {
            return Err(ComposeError::new(
                path,
                "captions and raw fragments go outside a matte or mask",
            ));
        }
        let transitions = lanes.visual.iter().flat_map(|lane| &lane.transitions);
        if let Some(transition) = transitions
            .clone()
            .find(|transition| !coverage_commutes(&transition.effect))
        {
            return Err(ComposeError::new(
                path,
                format!(
                    "a matte or mask over a sequence takes cuts and transitions that mix in place \
                     (`coverage_commutes` in schema/effects.v1.json); {} moves or adds to the \
                     picture under it",
                    transition.effect.id
                ),
            ));
        }
        let filled = lanes
            .visual
            .iter()
            .filter(|lane| !lane.clips.is_empty())
            .collect::<Vec<_>>();
        let matted = filled
            .iter()
            .flat_map(|lane| &lane.clips)
            .any(|clip| clip.matte.is_some());
        if matted {
            return Ok(false);
        }
        // Lanes that never show at once are one picture at a time.
        let overlaps = filled.iter().enumerate().any(|(index, lane)| {
            filled[index + 1..].iter().any(|other| {
                lane.clips.iter().any(|a| {
                    other.clips.iter().any(|b| {
                        a.timeline_range.start() < b.timeline_range.end()
                            && b.timeline_range.start() < a.timeline_range.end()
                    })
                })
            })
        });
        Ok(!overlaps)
    }

    /// Whether `lanes` hold exactly one visual clip that can be a matte.
    fn one_picture(lanes: &Lanes) -> bool {
        let clips = lanes
            .visual
            .iter()
            .flat_map(|lane| &lane.clips)
            .collect::<Vec<_>>();
        clips.len() == 1
            && clips[0].matte.is_none()
            && lanes
                .visual
                .iter()
                .all(|lane| lane.transitions.is_empty() && lane.captions.is_none())
    }

    /// `prim` drawn as one picture: a group of it alone.
    fn isolate(&mut self, prim: &Prim, slot: &Slot) -> Result<Lanes, ComposeError> {
        let group = GroupPrim {
            stack: StackPrim {
                head: Head {
                    path: prim.head().path.clone(),
                    ..Head::default()
                },
                children: vec![prim.clone()],
                inset: [0.0; 4],
                grid: None,
            },
            opacity: None,
            blend: alpha2_model::ClipBlendMode::Normal,
            effects: Vec::new(),
            transform: crate::lower::TransformPrim {
                position: None,
                scale: None,
                rotation: None,
                anchor: [0.5, 0.5],
                motion_blur: false,
            },
        };
        let mut lanes = Lanes::default();
        self.emit_group(&group, slot, &mut lanes)?;
        Ok(lanes)
    }

    /// The merged picture of `lanes`, placed over `0..len`, as nodes of `graph`.
    pub(super) fn group_picture(
        &mut self,
        graph: &mut Graph,
        lanes: &Lanes,
        len: i64,
        path: &str,
    ) -> Result<NodeId, ComposeError> {
        if lanes.visual.iter().any(|lane| !lane.transitions.is_empty()) {
            return Err(ComposeError::new(
                path,
                "a group draws its children as one picture over one time, so it holds no \
                 transitions; put the group in the sequence instead",
            ));
        }
        if lanes
            .visual
            .iter()
            .any(|lane| lane.captions.is_some() || lane.raw.is_some())
        {
            return Err(ComposeError::new(
                path,
                "captions and raw fragments go outside a group",
            ));
        }
        let clips = lanes
            .visual
            .iter()
            .flat_map(|lane| &lane.clips)
            .collect::<Vec<_>>();
        let named = clips
            .iter()
            .filter_map(|clip| clip.matte.as_ref().map(|matte| &matte.source))
            .collect::<HashSet<_>>();
        let mattes = clips
            .iter()
            .filter(|clip| named.contains(&clip.id))
            .map(|clip| (&clip.id, *clip))
            .collect::<HashMap<_, _>>();
        let mut layers = Vec::with_capacity(clips.len());
        for clip in &clips {
            if mattes.contains_key(&clip.id) {
                continue;
            }
            if self.is_adjustment(clip) {
                let backdrop = graph.add(NodeOp::Merge {
                    layers: std::mem::take(&mut layers),
                });
                let adjusted = self.group_adjustment(graph, clip, backdrop, len, path)?;
                layers.push(MergeLayer::new(Some(adjusted)));
                continue;
            }
            let mut node = self.group_layer(graph, clip, len, path)?;
            if let Some(matte) = &clip.matte {
                let matte_clip = mattes
                    .get(&matte.source)
                    .expect("a matte names a clip of the same lanes");
                let coverage = self.group_layer(graph, matte_clip, len, path)?;
                node = graph.add(NodeOp::Matte {
                    input: Some(node),
                    matte: Some(coverage),
                    mode: matte.mode,
                });
            }
            layers.push(MergeLayer {
                input: Some(node),
                blend_mode: clip.blend_mode,
                opacity: constant(1.0),
            });
        }
        if layers.len() > alpha2_model::MAX_MERGE_LAYERS {
            return Err(ComposeError::new(
                path,
                format!(
                    "it draws {} pictures as layers, and a group merges at most {}",
                    layers.len(),
                    alpha2_model::MAX_MERGE_LAYERS
                ),
            ));
        }
        Ok(graph.add(NodeOp::Merge { layers }))
    }

    fn group_adjustment(
        &self,
        graph: &mut Graph,
        clip: &Clip,
        backdrop: NodeId,
        len: i64,
        path: &str,
    ) -> Result<NodeId, ComposeError> {
        let Some(used) = &clip.composition else {
            return Ok(backdrop);
        };
        let composition = self
            .compositions
            .get(&used.id)
            .expect("a clip's composition is in the project");
        let (start, end) = (
            clip.timeline_range.start().ticks(),
            clip.timeline_range.end().ticks(),
        );
        if start != 0 {
            return Err(ComposeError::new(
                path,
                "an adjustment in a group takes its effects at the group's own time, so it \
                 starts with the group; a later start is not available in a group yet",
            ));
        }
        let mut adjusted = graph.inline(composition, &backdrop);
        if clip.blend_mode != alpha2_model::ClipBlendMode::Normal {
            adjusted = graph.add(NodeOp::Merge {
                layers: vec![
                    MergeLayer::new(Some(backdrop.clone())),
                    MergeLayer {
                        input: Some(adjusted),
                        blend_mode: clip.blend_mode,
                        opacity: constant(1.0),
                    },
                ],
            });
        }
        let mask = (!clip.masks.is_empty()).then(|| {
            let frame = graph.add(NodeOp::Generator {
                generator: Generator::Fill {
                    paint: Paint::Solid {
                        color: Rgba::new(1.0, 1.0, 1.0, 1.0),
                    },
                },
                inputs: BTreeMap::new(),
            });
            graph.add(NodeOp::ShapeMask {
                input: Some(frame),
                masks: clip.masks.clone(),
            })
        });
        Ok(graph.add(NodeOp::KeyMix {
            backdrop: Some(backdrop),
            input: Some(adjusted),
            mask,
            opacity: windowed(&clip.visual.opacity, start, end, len),
        }))
    }

    /// One clip of a group as nodes: its picture at the group's time, its composition, masks
    /// and transform, shown only over its own range.
    fn group_layer(
        &self,
        graph: &mut Graph,
        clip: &Clip,
        len: i64,
        path: &str,
    ) -> Result<NodeId, ComposeError> {
        let source = self
            .sources
            .get(&clip.source_id)
            .expect("a clip's source is in the project");
        let (start, end) = (
            clip.timeline_range.start().ticks(),
            clip.timeline_range.end().ticks(),
        );
        let plays = matches!(clip.time_map, TimeMap::Forward)
            && clip.source_range.end().ticks() - clip.source_range.start().ticks() == end - start;
        let still = still_source(source);
        if !still && (!plays || start != 0 || end < len) {
            return Err(ComposeError::new(
                path,
                "a video or animated picture in a group plays at its own speed over the group's \
                 whole time; speed, speed_points, reverse, loop, freeze and a later start or \
                 earlier end are not available in a group yet",
            ));
        }
        let picture = if source.kind == ModelKind::Composition {
            graph.add(NodeOp::Group {
                composition: source
                    .composition
                    .clone()
                    .expect("a composition source names its composition"),
                inputs: Vec::new(),
                controls: BTreeMap::new(),
            })
        } else {
            let from = (clip.source_range.start().ticks() - start).max(0);
            graph.add(NodeOp::Media {
                source_id: clip.source_id.clone(),
                start: MediaTime::from_ticks(if still { 0 } else { from }),
                frame_interpolation: if still {
                    alpha2_model::FrameInterpolation::Hold
                } else {
                    clip.frame_interpolation
                },
                time_map: None,
            })
        };
        let mut node = picture.clone();
        if let Some(used) = &clip.composition {
            let composition = self
                .compositions
                .get(&used.id)
                .expect("a clip's composition is in the project");
            if used.offset != MediaTime::ZERO || used.scale != TimeScale::ONE {
                return Err(ComposeError::new(
                    path,
                    "a picture in a group takes its composition at the group's own time",
                ));
            }
            node = graph.inline(composition, &picture);
        }
        if !clip.masks.is_empty() {
            node = graph.add(NodeOp::ShapeMask {
                input: Some(node),
                masks: clip.masks.clone(),
            });
        }
        let mut transform = clip.visual.clone();
        transform.opacity = windowed(&clip.visual.opacity, start, end, len);
        Ok(graph.add(NodeOp::Transform {
            input: Some(node),
            transform,
            motion_blur: clip.motion_blur,
        }))
    }

    /// Puts the sound of `lanes`, placed from 0, on audio lanes of `out` from `start`: audio
    /// lanes as they are, and each video's sound read from its file.
    pub(super) fn move_sound(&mut self, lanes: &Lanes, start: i64, out: &mut Lanes) {
        let shift = |clip: &mut Clip| {
            clip.timeline_range = range(
                clip.timeline_range.start().ticks() + start,
                clip.timeline_range.end().ticks() + start,
            );
        };
        for lane in &lanes.audio {
            let mut lane = lane.clone();
            lane.clips.iter_mut().for_each(shift);
            out.audio.push(lane);
        }
        for (owners, clip) in lanes
            .visual
            .iter()
            .flat_map(|lane| lane.clips.iter().map(move |clip| (&lane.owners, clip)))
        {
            let Some(file) = self
                .sources
                .get(&clip.source_id)
                .filter(|source| source.has_audio)
                .map(|source| source.locator.clone())
            else {
                continue;
            };
            if clip.audio.muted {
                continue;
            }
            let source = self.media_source(&file, ModelKind::Audio, true);
            let mut sound = Clip::new(
                self.clip_id(),
                source,
                clip.timeline_range,
                clip.source_range,
            );
            sound.audio = clip.audio.clone();
            sound.time_map = clip.time_map.clone();
            shift(&mut sound);
            let mut lane = Lane::new(TrackKind::Audio, owners, self.here());
            lane.clips.push(sound);
            out.audio.push(lane);
        }
    }

    /// `effect` over `input`, its named inputs drawn as nodes of the group.
    fn group_effect(
        &mut self,
        graph: &mut Graph,
        effect: &EffectPrim,
        input: NodeId,
        rect: Rect,
        (own, len): (i64, i64),
    ) -> Result<NodeId, ComposeError> {
        let mut inputs = BTreeMap::new();
        for (name, prim) in &effect.inputs {
            let slot = Slot::whole(len, rect, BTreeSet::new());
            let mut lanes = Lanes::default();
            if let Some(placed) = self.place(prim, &slot, "its parent")? {
                self.emit(prim, &placed, &mut lanes)?;
            }
            let picture =
                self.group_picture(graph, &lanes, len, &format!("{}.{name}", effect.path))?;
            inputs.insert(name.clone(), Some(picture));
        }
        let whole = range(0, own);
        let params = effect
            .params
            .iter()
            .map(|(name, anim)| (name.clone(), effect_param(anim, whole)))
            .collect();
        Ok(graph.add(NodeOp::Effect {
            input: Some(input),
            inputs,
            effect: ClipEffect {
                id: effect.id.clone(),
                version: effect.version,
                params,
                resources: BTreeMap::new(),
            },
        }))
    }

    /// The group's opacity and movement over `0..len`, about its anchor in `rect`.
    fn group_transform(&self, group: &GroupPrim, rect: Rect, len: i64) -> VisualProperties {
        let (width, height) = self.canvas_px();
        let whole = range(0, len);
        let anchor = Vec2::new(
            (rect.x + group.transform.anchor[0] * rect.width) / width,
            (rect.y + group.transform.anchor[1] * rect.height) / height,
        );
        let position = group.transform.position.as_ref().map_or(
            AnimatedPoint::Constant { value: anchor },
            |position| {
                AnimatedPoint::from(
                    animated(position, whole)
                        .map(|[x, y]| Vec2::new(anchor.x + x / width, anchor.y + y / height)),
                )
            },
        );
        VisualProperties {
            correction: None,
            orient: alpha2_model::Orient::None,
            position,
            anchor,
            scale: group
                .transform
                .scale
                .as_ref()
                .map_or(constant(Vec2::new(1.0, 1.0)), |scale| {
                    animated(scale, whole).map(|scale| Vec2::new(*scale, *scale))
                }),
            rotation_degrees: group
                .transform
                .rotation
                .as_ref()
                .map_or(constant(0.0), |rotation| animated(rotation, whole)),
            opacity: group
                .opacity
                .as_ref()
                .map_or(constant(1.0), |opacity| animated(opacity, whole)),
        }
    }

    pub(super) fn area_clip(
        &mut self,
        generator: Generator,
        rect: Rect,
        (start, end): (i64, i64),
        opacity: &Opacity,
    ) -> Clip {
        let (width, height) = self.canvas_px();
        let source = self.generated_source(generator);
        let mut clip = Clip::new(
            self.clip_id(),
            source,
            range(start, end),
            range(0, end - start),
        );
        clip.visual = VisualProperties {
            correction: None,
            orient: alpha2_model::Orient::None,
            position: AnimatedPoint::Constant {
                value: Vec2::new(
                    (rect.x + 0.5 * rect.width) / width,
                    (rect.y + 0.5 * rect.height) / height,
                ),
            },
            anchor: Vec2::new(0.5, 0.5),
            scale: constant(Vec2::new(rect.width / width, rect.height / height)),
            rotation_degrees: constant(0.0),
            opacity: opacity.animation(clip.timeline_range),
        };
        clip
    }
}

const ADJUSTMENT_TAKES_NO_MATTE: &str =
    "an adjustment takes no matte; wrap it in a mask, or put it in a group with what it adjusts";

/// The nodes of one group composition, with fresh ids.
#[derive(Default)]
pub(super) struct Graph {
    pub(super) nodes: Vec<CompositionNode>,
    next: u32,
}

impl Graph {
    fn id(&mut self) -> NodeId {
        self.next += 1;
        NodeId::new(format!("n{}", self.next)).expect("a generated id is not empty")
    }

    pub(super) fn add(&mut self, op: NodeOp) -> NodeId {
        let id = self.id();
        self.nodes.push(CompositionNode::new(id.clone(), op));
        id
    }

    /// Copies `composition`'s nodes in with fresh ids, its clip node read as `picture`; returns
    /// its output.
    fn inline(&mut self, composition: &Composition, picture: &NodeId) -> NodeId {
        let mut ids = BTreeMap::new();
        for node in &composition.nodes {
            let id = if matches!(node.op, NodeOp::Clip {}) {
                picture.clone()
            } else {
                self.id()
            };
            ids.insert(node.id.clone(), id);
        }
        for node in &composition.nodes {
            if matches!(node.op, NodeOp::Clip {}) {
                continue;
            }
            let mut op = node.op.clone();
            remap_inputs(&mut op, &ids);
            let mut copy = CompositionNode::new(ids[&node.id].clone(), op);
            copy.bypass = node.bypass;
            self.nodes.push(copy);
        }
        composition
            .output
            .as_ref()
            .and_then(|output| ids.get(output))
            .cloned()
            .unwrap_or_else(|| picture.clone())
    }
}

/// Renames every input `op` reads through `ids`.
fn remap_inputs(op: &mut NodeOp, ids: &BTreeMap<NodeId, NodeId>) {
    let rename = |input: &mut Option<NodeId>| {
        if let Some(id) = input.as_mut()
            && let Some(renamed) = ids.get(id)
        {
            *id = renamed.clone();
        }
    };
    match op {
        NodeOp::Effect { input, inputs, .. } => {
            rename(input);
            inputs.values_mut().for_each(rename);
        }
        NodeOp::Transition { from, to, .. } => {
            rename(from);
            rename(to);
        }
        NodeOp::Transform { input, .. }
        | NodeOp::ShapeMask { input, .. }
        | NodeOp::TimeOffset { input, .. } => rename(input),
        NodeOp::Merge { layers } => layers.iter_mut().for_each(|layer| rename(&mut layer.input)),
        NodeOp::Matte { input, matte, .. } => {
            rename(input);
            rename(matte);
        }
        NodeOp::KeyMix {
            backdrop,
            input,
            mask,
            ..
        } => {
            rename(backdrop);
            rename(input);
            rename(mask);
        }
        NodeOp::Group { inputs, .. } => inputs.iter_mut().for_each(rename),
        _ => {}
    }
}
