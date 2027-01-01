use std::collections::BTreeMap;

use alpha2_model::{
    Animated, AnimatedPoint, Captions, Clip, ClipComposition, ClipEffect, ClipId, Dash, FillRule,
    FontSizeFit, Generator, Interpolation, Keyframe, LayoutNode, LineClamp, LoopMode,
    MAX_KEYFRAMES, MediaKind as ModelKind, MediaSource, Paint, RangeShape, RangeUnits,
    RectangleGeometry, Rgba, ShapeGeometry, ShapeItem, ShapeMask, StrokeItem, TextAlign,
    TextAnimator, TextAnimatorProperties, TextBackground, TextSelector, TextStyle, TimeMap,
    TrackKind, TrimItem, TrimMode, Vec2, VisualProperties,
};
use alpha2_time::{MediaTime, TimeRange};

use crate::ComposeError;
use crate::lower::{
    AnimPrim, AudioPrim, CaptionsPrim, Content, CounterContent, RevealPrim, ShapeContent, Visual,
    align_point,
};

use super::motion::{
    Fitted, Opacity, Placement, Ramp, animated, effect_param, keys_fit, last_key, linear,
    reciprocal, written_out,
};
use super::timeline::{VideoPlan, played_range, video_plan};
use super::{Context, Lane, Lanes, MAX_COUNTER_FRAMES, Rect, Slot, constant, range};

impl Context<'_> {
    #[allow(clippy::too_many_lines)]
    pub(super) fn emit_visual(
        &mut self,
        visual: &Visual,
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let rect = slot.rect.inset(visual.inset, &visual.head.path)?;
        let (start, end) = (slot.start, slot.start + slot.len);
        let opacity = Opacity {
            base: visual.opacity,
            start,
            end,
            fade_in: visual.fade_in,
            fade_out: visual.fade_out,
        };
        let mut lane = Lane::new(TrackKind::Video, &slot.owners, self.here());
        match &visual.content {
            Content::Video(video) => {
                let plan = video_plan(video, &visual.head.path, slot.hold, slot.own, slot.len)?;
                let source = self.media_source(&video.file, ModelKind::Video, video.has_audio);
                let mut clips = Vec::new();
                let frozen = |id: ClipId, from: i64, held: i64| {
                    let mut clip = Clip::new(
                        id,
                        source.clone(),
                        range(from, end),
                        range(held, (held + video.frame_ticks).min(video.trim_end)),
                    );
                    clip.time_map = TimeMap::Freeze {
                        source_time: MediaTime::from_ticks(held),
                    };
                    clip
                };
                match plan {
                    VideoPlan::Stretch { to, freeze } => {
                        let mut clip = Clip::new(
                            self.clip_id(),
                            source.clone(),
                            range(start, start + to),
                            range(video.trim_start, video.trim_end),
                        );
                        let mut held = (video.trim_end - video.frame_ticks).max(video.trim_start);
                        if video.reverse {
                            clip.time_map = TimeMap::Reverse;
                            held = video.trim_start;
                        }
                        clips.push(clip);
                        if freeze {
                            clips.push(frozen(self.clip_id(), start + to, held));
                        }
                    }
                    VideoPlan::Loop { source_end } => {
                        let mut clip = Clip::new(
                            self.clip_id(),
                            source,
                            range(start, end),
                            range(video.trim_start, source_end),
                        );
                        clip.time_map = TimeMap::Loop {
                            mode: LoopMode::Repeat,
                        };
                        clips.push(clip);
                    }
                    VideoPlan::Play { play, freeze } => {
                        let (played, time_map, held) =
                            played_range(video, &visual.head.path, start, play)?;
                        let mut clip = Clip::new(
                            self.clip_id(),
                            source.clone(),
                            range(start, start + play),
                            played,
                        );
                        clip.time_map = time_map;
                        clips.push(clip);
                        if freeze {
                            clips.push(frozen(self.clip_id(), start + play, held));
                        }
                    }
                }
                let composition = video.blur.map(|radius| self.blur_composition(radius));
                let span = range(start, end);
                let zoom = Self::zoom_over(visual, span, slot)?;
                let masks = self.picture_masks(video.size, rect, visual, &zoom, span)?;
                let zoom = Self::zoom_under_motions(visual, zoom, &slot.motions, span)?;
                for clip in &mut clips {
                    clip.visual = self.picture_visual(
                        video.size,
                        rect,
                        visual,
                        &zoom,
                        &opacity,
                        clip.timeline_range,
                    );
                    clip.masks.clone_from(&masks);
                    clip.composition = composition.clone().map(ClipComposition::new);
                    clip.audio.gain = constant(video.volume);
                    clip.audio.muted = video.muted;
                    // At speed 1 the document stays unchanged.
                    let curved = matches!(clip.time_map, TimeMap::Curve { .. });
                    let plays =
                        curved || matches!(clip.time_map, TimeMap::Forward | TimeMap::Reverse);
                    let sped =
                        curved || clip.timeline_range.duration() != clip.source_range.duration();
                    clip.audio.preserve_pitch = video.preserve_pitch && plays && sped;
                    if plays {
                        clip.audio.pitch_cents = video.pitch_cents;
                    }
                    if !matches!(clip.time_map, TimeMap::Freeze { .. }) {
                        clip.frame_interpolation = video.frame_interpolation;
                    }
                }
                lane.clips = clips;
            }
            Content::Image { file, size, blur } => {
                let source = self.media_source(file, ModelKind::Image, false);
                let mut clip = Clip::new(
                    self.clip_id(),
                    source,
                    range(start, end),
                    range(0, slot.len),
                );
                let span = clip.timeline_range;
                let zoom = Self::zoom_over(visual, span, slot)?;
                clip.masks = self.picture_masks(*size, rect, visual, &zoom, span)?;
                let zoom = Self::zoom_under_motions(visual, zoom, &slot.motions, span)?;
                clip.visual = self.picture_visual(*size, rect, visual, &zoom, &opacity, span);
                clip.composition =
                    blur.map(|radius| ClipComposition::new(self.blur_composition(radius)));
                lane.clips.push(clip);
            }
            Content::Shape(shape) => {
                let items = self.shape_items(shape, rect, slot.own);
                let source = self.generated_source(Generator::Shapes { items });
                let mut clip = Clip::new(
                    self.clip_id(),
                    source,
                    range(start, end),
                    range(0, slot.len),
                );
                clip.visual.opacity = opacity.animation(clip.timeline_range);
                if slot.motions.iter().any(Ramp::scales) {
                    let (width, height) = self.canvas_px();
                    let point = Vec2::new(
                        (rect.x + 0.5 * rect.width) / width,
                        (rect.y + 0.5 * rect.height) / height,
                    );
                    clip.visual.position = AnimatedPoint::Constant { value: point };
                    clip.visual.anchor = point;
                }
                lane.clips.push(clip);
            }
            Content::Color(color) => {
                let fill = Generator::Fill {
                    paint: Paint::Solid { color: *color },
                };
                lane.clips
                    .push(self.area_clip(fill, rect, (start, end), &opacity));
            }
            Content::Generator(generator) => {
                let whole = range(0, slot.own);
                let effect = ClipEffect {
                    id: generator.id.clone(),
                    version: generator.version,
                    params: generator
                        .params
                        .iter()
                        .map(|(name, anim)| (name.clone(), effect_param(anim, whole)))
                        .collect(),
                    resources: BTreeMap::new(),
                };
                lane.clips.push(self.area_clip(
                    Generator::Effect { effect },
                    rect,
                    (start, end),
                    &opacity,
                ));
            }
            Content::Layout(root, inputs) => {
                let (width, height) = self.canvas_px();
                let source = if inputs.is_empty() {
                    self.generated_source(Generator::Layout { root: root.clone() })
                } else {
                    self.layout_with_images(root, inputs, slot, out, &visual.head.path)?
                };
                let mut clip = Clip::new(
                    self.clip_id(),
                    source,
                    range(start, end),
                    range(0, slot.len),
                );
                let (x, y) = align_point(visual.align);
                let scale = (rect.width / width).min(rect.height / height);
                clip.visual = VisualProperties {
                    correction: None,
                    orient: alpha2_model::Orient::None,
                    position: AnimatedPoint::Constant {
                        value: Vec2::new(
                            (rect.x + x * rect.width) / width,
                            (rect.y + y * rect.height) / height,
                        ),
                    },
                    anchor: Vec2::new(x, y),
                    scale: constant(Vec2::new(scale, scale)),
                    rotation_degrees: constant(0.0),
                    opacity: opacity.animation(clip.timeline_range),
                };
                lane.clips.push(clip);
            }
            Content::Text(text) => {
                let (width, height) = self.canvas_px();
                let (x, y) = align_point(visual.align);
                let font_px = text.font_px;
                let font_size = |px: f32| px / self.short_side();
                let style = TextStyle {
                    font_family: text.family.clone(),
                    font_size: font_size(font_px),
                    font_size_fit: text.fit.map(|(min, max)| FontSizeFit {
                        min: font_size(min),
                        max: Some(font_size(max)),
                    }),
                    line_clamp: text.ellipsis.clone().map(|block_ellipsis| LineClamp {
                        max_lines: text.max_lines,
                        block_ellipsis,
                    }),
                    max_height: (text.fit.is_some() || text.ellipsis.is_some())
                        .then(|| (rect.height / height).clamp(0.001, 1.0)),
                    fill: Paint::Solid { color: text.color }.into(),
                    align: match x {
                        x if x < 0.25 => TextAlign::Start,
                        x if x > 0.75 => TextAlign::End,
                        _ => TextAlign::Center,
                    },
                    max_width: (rect.width / width).clamp(0.001, 1.0),
                    position: Vec2::new(
                        (rect.x + x * rect.width) / width,
                        (rect.y + y * rect.height) / height,
                    ),
                    anchor: Vec2::new(x, y),
                    strokes: text.strokes.clone(),
                    shadows: text.shadows.clone(),
                    background: text
                        .background
                        .map(|color| TextBackground::padded(color, 0.3)),
                    animators: text
                        .reveal
                        .as_ref()
                        .map(|reveal| vec![reveal_animator(reveal, font_px, slot.len)])
                        .unwrap_or_default(),
                    ..TextStyle::default()
                };
                let text_point = style.position;
                let source = self.generated_source(Generator::Text {
                    text: text.text.clone().into(),
                    style: Box::new(style),
                });
                let mut clip = Clip::new(
                    self.clip_id(),
                    source,
                    range(start, end),
                    range(0, slot.len),
                );
                clip.visual.opacity = opacity.animation(clip.timeline_range);
                // A scale grows about the text, not about the canvas centre.
                if slot.motions.iter().any(Ramp::scales) {
                    clip.visual.position = AnimatedPoint::Constant { value: text_point };
                    clip.visual.anchor = text_point;
                }
                lane.clips.push(clip);
            }
            Content::Counter(counter) => {
                let root = self.counter_root(counter, rect, visual, start, slot.own)?;
                let source = self.generated_source(Generator::Layout {
                    root: Box::new(root),
                });
                let mut clip = Clip::new(
                    self.clip_id(),
                    source,
                    range(start, end),
                    range(0, slot.len),
                );
                clip.visual.opacity = opacity.animation(clip.timeline_range);
                let (x, y) = align_point(visual.align);
                if slot.motions.iter().any(Ramp::scales) {
                    let point = Vec2::new(
                        (rect.x + x * rect.width) / self.canvas_px().0,
                        (rect.y + y * rect.height) / self.canvas_px().1,
                    );
                    clip.visual.position = AnimatedPoint::Constant { value: point };
                    clip.visual.anchor = point;
                }
                lane.clips.push(clip);
            }
        }
        if !slot.motions.is_empty() {
            for clip in &mut lane.clips {
                let range = clip.timeline_range;
                self.apply_motion(&mut clip.visual, &opacity, &slot.motions, range);
                if matches!(&clip.visual.scale, Animated::Keyframes { keyframes, .. }
                    if keyframes.len() > MAX_KEYFRAMES)
                {
                    return Err(Self::too_many_zoom_keys(visual, "moving"));
                }
            }
        }
        for clip in &mut lane.clips {
            clip.motion_blur = visual.motion_blur;
        }
        out.visual.push(lane);
        Ok(())
    }

    /// The zoom over the length the node is given, else over the whole `span` it shows. Refuses
    /// keys past the latest time a project holds.
    fn zoom_over(
        visual: &Visual,
        span: TimeRange,
        slot: &Slot,
    ) -> Result<Animated<f32>, ComposeError> {
        let Some(zoom) = &visual.zoom else {
            return Ok(constant(1.0));
        };
        let path = format!("{}.zoom", visual.head.path);
        let length = if visual.head.duration.is_some() {
            slot.own
        } else {
            slot.len
        };
        let keyed = range(slot.start, slot.start + length);
        keys_fit([last_key(zoom, length)], keyed, &path)?;
        let zoom = animated(zoom, keyed);
        let [least, _] = alpha2_eval::curves::range(&zoom, span);
        if least <= 0.0 {
            return Err(ComposeError::new(
                &path,
                format!("it falls to {least} while the picture is shown, and a zoom stays above 0"),
            ));
        }
        Ok(zoom)
    }

    fn zoom_under_motions(
        visual: &Visual,
        zoom: Animated<f32>,
        motions: &[Ramp],
        span: TimeRange,
    ) -> Result<Animated<f32>, ComposeError> {
        if !motions.iter().any(Ramp::scales) {
            return Ok(zoom);
        }
        written_out(&zoom, span).ok_or_else(|| Self::too_many_zoom_keys(visual, "moving"))
    }

    fn too_many_zoom_keys(visual: &Visual, doing: &str) -> ComposeError {
        ComposeError::new(
            &format!("{}.zoom", visual.head.path),
            format!(
                "{doing} the picture over this zoom takes more than {MAX_KEYFRAMES} keyframes; \
                 give it fewer keys or a longer period"
            ),
        )
    }

    /// A shape's items placed in `rect`, animated over `0..len` of the picture's time.
    fn shape_items(&self, shape: &ShapeContent, rect: Rect, len: i64) -> Vec<ShapeItem> {
        shape_items_placed(shape, Placement::new(rect, self.canvas_px()), len)
    }

    /// The frame a count from `start` over `count` ticks begins in, refused at `path` when it
    /// spans more than [`MAX_COUNTER_FRAMES`].
    fn counter_frames(&self, start: i64, count: i64, path: &str) -> Result<i64, ComposeError> {
        let first = self
            .rate
            .frame_at_or_before(MediaTime::from_ticks(start))
            .unwrap_or(0);
        let frames = self
            .rate
            .frame_at_or_before(MediaTime::from_ticks(start + count))
            .unwrap_or(i64::MAX)
            .saturating_sub(first);
        if frames > MAX_COUNTER_FRAMES {
            return Err(ComposeError::new(
                path,
                format!(
                    "the count spans {frames} frames, and a counter counts over at most \
                     {MAX_COUNTER_FRAMES}"
                ),
            ));
        }
        Ok(first)
    }

    /// A counter's layout tree: its text, keyed on the frame grid, placed in `rect` by padding the
    /// canvas-sized root.
    fn counter_root(
        &self,
        counter: &CounterContent,
        rect: Rect,
        visual: &Visual,
        start: i64,
        len: i64,
    ) -> Result<LayoutNode, ComposeError> {
        let count = counter
            .count
            .unwrap_or_else(|| self.last_frame_start(start, len))
            .clamp(1, len.max(1));
        let ease = |progress: f64| counter.easing.apply(progress);
        let value_at = |picture: i64| {
            #[allow(clippy::cast_precision_loss)]
            let progress = (picture as f64 / count as f64).clamp(0.0, 1.0);
            format_number(
                counter.start + (counter.end - counter.start) * ease(progress),
                counter,
            )
        };
        let first = self.counter_frames(start, count, &visual.head.path)?;
        // Frame starts on the timeline grid, as picture times from the clip's start.
        let mut keyframes: Vec<Keyframe<String>> = Vec::new();
        let mut push = |picture: i64, value: String| {
            if keyframes.last().is_none_or(|last| last.value != value) {
                keyframes.push(Keyframe {
                    time: MediaTime::from_ticks(picture),
                    value,
                    interpolation: Interpolation::Hold,
                });
            }
        };
        push(0, value_at(0));
        for index in first.. {
            let Some(time) = self.rate.frame_start(index) else {
                break;
            };
            let picture = time.ticks() - start;
            if picture <= 0 {
                continue;
            }
            if picture >= count {
                break;
            }
            push(picture, value_at(picture));
        }
        if count < len {
            push(count, value_at(count));
        }
        let text = if keyframes.len() == 1 {
            constant(keyframes.remove(0).value)
        } else {
            Animated::keyed(keyframes)
        };
        let (x, y) = align_point(visual.align);
        let place = |fraction: f32| match fraction {
            f if f < 0.25 => "start",
            f if f > 0.75 => "end",
            _ => "center",
        };
        let [top, right, bottom, left] = rect.margins(self.canvas_px(), &visual.head.path)?;
        let mut leaf = serde_json::json!({
            "text": text,
            "font_size": constant(counter.font_px / self.short_side()),
            "fill": Paint::Solid { color: counter.color },
            "text_align": place(x),
        });
        if let Some(family) = &counter.family {
            leaf["font_family"] = serde_json::json!(family);
        }
        if !counter.strokes.is_empty() {
            leaf["strokes"] = serde_json::json!(counter.strokes);
        }
        if !counter.shadows.is_empty() {
            leaf["shadows"] = serde_json::json!(counter.shadows);
        }
        let root = serde_json::json!({
            "padding": constant(format!("{top}px {right}px {bottom}px {left}px")),
            "justify_content": place(x),
            "align_items": place(y),
            "children": [leaf],
        });
        serde_json::from_value(root).map_err(|error| {
            ComposeError::new(
                &visual.head.path,
                format!("a counter field is invalid: {error}"),
            )
        })
    }

    fn picture_visual(
        &self,
        size: (u32, u32),
        rect: Rect,
        visual: &Visual,
        zoom: &Animated<f32>,
        opacity: &Opacity,
        clip: TimeRange,
    ) -> VisualProperties {
        let (width, height) = self.canvas_px();
        let fitted = Fitted::new(size, (width, height), rect, visual.fit);
        let (x, y) = align_point(visual.align);
        let scale = zoom.map(|zoom| Vec2::new(fitted.scale.x * zoom, fitted.scale.y * zoom));
        VisualProperties {
            correction: None,
            orient: alpha2_model::Orient::None,
            position: AnimatedPoint::Constant {
                value: Vec2::new(
                    (rect.x + x * rect.width) / width,
                    (rect.y + y * rect.height) / height,
                ),
            },
            anchor: fitted.in_frame(Vec2::new(x, y)),
            scale,
            rotation_degrees: constant(0.0),
            opacity: opacity.animation(clip),
        }
    }

    fn picture_masks(
        &self,
        size: (u32, u32),
        rect: Rect,
        visual: &Visual,
        zoom: &Animated<f32>,
        span: TimeRange,
    ) -> Result<Vec<ShapeMask>, ComposeError> {
        let (width, height) = self.canvas_px();
        let fitted = Fitted::new(size, (width, height), rect, visual.fit);
        let (x, y) = align_point(visual.align);
        #[expect(clippy::cast_possible_truncation, reason = "a bound of `f32` values")]
        let [least, greatest] = alpha2_eval::curves::range(zoom, span).map(|zoom| zoom as f32);
        let overflows = fitted.displayed.0 * greatest > rect.width * 1.0001
            || fitted.displayed.1 * greatest > rect.height * 1.0001;
        if rect == self.canvas_rect() || !overflows {
            return Ok(Vec::new());
        }
        // The part of the picture inside `rect`, in its own unit square, at zoom `zoom`.
        let visible = |zoom: f32| {
            let part = |area: f32, shown: f32| if shown > area { area / shown } else { 1.0 };
            let (u, v) = (
                part(rect.width, fitted.displayed.0 * zoom),
                part(rect.height, fitted.displayed.1 * zoom),
            );
            (
                fitted.in_frame(Vec2::new(x + (0.5 - x) * u, y + (0.5 - y) * v)),
                Vec2::new(u * fitted.frame_part.x, v * fitted.frame_part.y),
            )
        };
        #[expect(clippy::float_cmp, reason = "exactly equal bounds make no animation")]
        let still = least == greatest;
        let crop = if still {
            constant(visible(least))
        } else {
            reciprocal(zoom, span)
                .ok_or_else(|| Self::too_many_zoom_keys(visual, "cropping"))?
                .map(|zoom| visible(*zoom))
        };
        let center = AnimatedPoint::from(crop.map(|(center, _)| *center));
        let size = crop.map(|(_, size)| *size);
        Ok(vec![ShapeMask {
            shape: ShapeGeometry::Rectangle(RectangleGeometry {
                center,
                size,
                corner_radius: constant(0.0),
                rotation_degrees: constant(0.0),
            }),
            feather: constant(0.0),
            invert: false,
            mode: alpha2_model::MaskMode::Add,
            fill_rule: alpha2_model::FillRule::default(),
        }])
    }

    #[inline(never)]
    pub(super) fn emit_captions(&mut self, captions: &CaptionsPrim, slot: &Slot, out: &mut Lanes) {
        let end = slot.start + slot.len;
        let own_end = slot.start + slot.own;
        let cues = captions
            .cues
            .iter()
            .filter_map(|cue| {
                let start = slot.start + cue.timeline_range.start().ticks();
                let stop = slot.start + cue.timeline_range.end().ticks();
                let held_past_the_node = stop > own_end;
                let stop = if held_past_the_node { end } else { stop };
                (start < own_end).then(|| {
                    // The cue as given, moved to its place and cut at the slot's end.
                    let mut placed = cue.clone();
                    placed.timeline_range = range(start, stop);
                    crate::lower::clip_runs(&mut placed);
                    placed
                })
            })
            .collect::<Vec<_>>();
        let mut shown = Captions {
            from_words: None,
            speaker_label: None,
            style: captions.style.clone(),
            styles: captions.styles.clone(),
            cues,
        };
        let bar = captions.bar.as_ref();
        if let Some((bar, (top, bottom))) =
            bar.and_then(|bar| Some((bar, self.bar_edges(&shown, bar)?)))
        {
            let color = bar.color;
            let opacity = Opacity {
                base: color.alpha,
                start: slot.start,
                end,
                fade_in: 0,
                fade_out: 0,
            };
            let source = self.generated_source(Generator::Fill {
                paint: Paint::Solid {
                    color: Rgba::new(color.red, color.green, color.blue, 1.0),
                },
            });
            let mut clip = Clip::new(
                self.clip_id(),
                source,
                range(slot.start, end),
                range(0, slot.len),
            );
            clip.visual = VisualProperties {
                correction: None,
                orient: alpha2_model::Orient::None,
                position: AnimatedPoint::Constant {
                    value: Vec2::new(0.5, f32::midpoint(top, bottom)),
                },
                anchor: Vec2::new(0.5, 0.5),
                scale: constant(Vec2::new(1.0, bottom - top)),
                rotation_degrees: constant(0.0),
                opacity: opacity.animation(clip.timeline_range),
            };
            if !slot.motions.is_empty() {
                let whole = clip.timeline_range;
                self.apply_motion(&mut clip.visual, &opacity, &slot.motions, whole);
            }
            let mut lane = Lane::new(TrackKind::Video, &slot.owners, self.here());
            lane.clips.push(clip);
            out.visual.push(lane);
        }
        if !shown.cues.is_empty() {
            let node = range(slot.start, end);
            let moving = slot
                .motions
                .iter()
                .filter_map(|ramp| ramp.moves_over(node))
                .collect::<Vec<_>>();
            let moved = self.cues_as_texts(&mut shown, &moving);
            if !shown.cues.is_empty() {
                let mut lane = Lane::new(TrackKind::Caption, &slot.owners, self.here());
                lane.captions = Some(shown);
                out.visual.push(lane);
            }
            for mut clips in moved {
                for clip in &mut clips {
                    let whole = clip.timeline_range;
                    let opacity = Opacity {
                        base: 1.0,
                        start: whole.start().ticks(),
                        end: whole.end().ticks(),
                        fade_in: 0,
                        fade_out: 0,
                    };
                    self.apply_motion(&mut clip.visual, &opacity, &slot.motions, whole);
                }
                let mut lane = Lane::new(TrackKind::Video, &slot.owners, self.here());
                lane.clips = clips;
                out.visual.push(lane);
            }
        }
    }

    #[inline(never)]
    pub(super) fn emit_audio(&mut self, audio: &AudioPrim, slot: &Slot, out: &mut Lanes) {
        let source = self.media_source(&audio.file, ModelKind::Audio, true);
        let natural = audio.trim_end - audio.trim_start;
        let looped = audio.looped && slot.own > natural;
        let play = if looped {
            slot.own
        } else {
            slot.own.min(natural)
        };
        let source_range = if looped {
            range(audio.trim_start, audio.trim_end)
        } else {
            range(audio.trim_start, audio.trim_start + play)
        };
        let mut clip = Clip::new(
            self.clip_id(),
            source,
            range(slot.start, slot.start + play),
            source_range,
        );
        if looped {
            clip.time_map = TimeMap::Loop {
                mode: LoopMode::Repeat,
            };
        }
        clip.audio.gain = constant(audio.volume);
        clip.audio.fade_in = MediaTime::from_ticks(audio.fade_in.min(play));
        clip.audio.fade_out =
            MediaTime::from_ticks(audio.fade_out.min(play - clip.audio.fade_in.ticks()));
        let mut lane = Lane::new(TrackKind::Audio, &slot.owners, self.here());
        lane.clips.push(clip);
        lane.duck = audio
            .duck_under
            .clone()
            .map(|target| (target, audio.duck_depth_db, audio.head.path.clone()));
        out.audio.push(lane);
    }
}

/// Whether `source` shows the same picture at every time: a still, or a generated picture with
/// nothing keyed or animated.
pub(super) fn still_source(source: &MediaSource) -> bool {
    match source.kind {
        ModelKind::Image => true,
        ModelKind::Generated => {
            source
                .generator
                .as_ref()
                .is_some_and(|generator| match generator {
                    Generator::Fill { .. } => true,
                    Generator::Text { text, style } => {
                        style.animators.is_empty()
                            && style.highlight.is_none()
                            && !style.has_keyed_values()
                            && !text.varies()
                            && !text.runs().iter().any(|run| {
                                run.style
                                    .as_ref()
                                    .is_some_and(alpha2_model::TextRunStyle::has_keyed_values)
                            })
                    }
                    Generator::Effect { effect }
                        if !effect.id.starts_with(alpha2_model::BUILTIN_EFFECT_PREFIX) =>
                    {
                        false
                    }
                    other => !serde_json::to_string(other)
                        .is_ok_and(|text| text.contains("\"keyframes\"")),
                })
        }
        _ => false,
    }
}

/// A shape's outlines, trim, stroke and fill as shape items, placed by `place`, animated over
/// `0..len` of the picture's time.
pub(super) fn shape_items_placed(
    shape: &ShapeContent,
    place: Placement,
    len: i64,
) -> Vec<ShapeItem> {
    let whole = range(0, len);
    let length = |anim: &AnimPrim<f32>| animated(anim, whole).map(|value| place.length(*value));
    let plain = |anim: &AnimPrim<f32>| animated(anim, whole);
    let mut items = shape
        .geometry
        .iter()
        .map(|geometry| match place.geometry(geometry, whole) {
            ShapeGeometry::Rectangle(rectangle) => ShapeItem::Rectangle(rectangle),
            ShapeGeometry::Ellipse(ellipse) => ShapeItem::Ellipse(ellipse),
            ShapeGeometry::Polystar(polystar) => ShapeItem::Polystar(polystar),
            ShapeGeometry::Path(path) => ShapeItem::Path(path),
        })
        .collect::<Vec<_>>();
    if let Some(trim) = &shape.trim {
        items.push(ShapeItem::Trim(TrimItem {
            start: plain(&trim.start),
            end: plain(&trim.end),
            offset: plain(&trim.offset),
            mode: TrimMode::default(),
        }));
    }
    if let Some(stroke) = &shape.stroke {
        items.push(ShapeItem::Stroke(StrokeItem {
            paint: constant(place.paint(&stroke.paint)),
            width: length(&stroke.width),
            cap: stroke.cap,
            join: stroke.join,
            dash: (!stroke.dash.is_empty()).then(|| Dash {
                pattern: stroke
                    .dash
                    .iter()
                    .map(|dash| constant(place.length(*dash)))
                    .collect(),
                offset: constant(0.0),
            }),
            opacity: constant(1.0),
            miter_limit: 4.0,
        }));
    }
    if let Some(fill) = &shape.fill {
        items.push(ShapeItem::Fill {
            paint: constant(place.paint(fill)),
            opacity: constant(1.0),
            rule: FillRule::default(),
        });
    }
    items
}

/// The Range animator that reveals a text unit by unit: unit `i` is fully selected (hidden, and
/// moved down by the rise) until `i * stagger`, and unselected `duration` later. The selector's
/// offset sweeps linearly, so each unit changes at a constant rate before the easing.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub(super) fn reveal_animator(reveal: &RevealPrim, font_px: f32, len: i64) -> TextAnimator {
    let stagger = reveal.stagger as f64;
    let width = reveal.duration as f64 / stagger;
    let offset = |picture: f64| (picture / stagger - width + 0.5) as f32;
    let last = (len as f64)
        .min((f64::from(alpha2_model::MAX_RANGE_INDEX) * 2.0 - 0.5 + width) * stagger)
        .max(1.0);
    TextAnimator {
        selector: TextSelector::Range {
            based_on: reveal.unit,
            units: RangeUnits::Index,
            start: constant(0.0),
            end: constant(width as f32),
            offset: Animated::keyed(vec![
                linear(MediaTime::from_ticks(0), offset(0.0)),
                linear(MediaTime::from_ticks(last as i64), offset(last.floor())),
            ]),
            shape: RangeShape::RampUp,
            amount: constant(1.0),
            easing: turned(&reveal.easing),
            order: reveal.order,
            seed: reveal.seed,
        },
        properties: TextAnimatorProperties {
            opacity: Some(constant(0.0)),
            offset: (reveal.rise > 0.0).then(|| constant(Vec2::new(0.0, reveal.rise / font_px))),
            ..TextAnimatorProperties::default()
        },
    }
}

fn turned(easing: &alpha2_model::Easing) -> alpha2_model::Easing {
    use alpha2_model::{Easing, StepPosition, Steps};
    match easing {
        Easing::Linear => Easing::Linear,
        Easing::CubicBezier(curve) => Easing::CubicBezier(curve.reversed()),
        Easing::Steps(steps) => Easing::Steps(Steps {
            count: steps.count,
            position: match steps.position {
                StepPosition::Start => StepPosition::End,
                StepPosition::End => StepPosition::Start,
                position @ (StepPosition::None | StepPosition::Both) => position,
            },
        }),
        Easing::Points { points } => Easing::Points {
            points: alpha2_model::easing_points_reversed(points),
        },
    }
}

/// `value` rounded to the counter's decimals and written in its format.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn format_number(value: f64, counter: &CounterContent) -> String {
    let scale = 10_u64.pow(counter.decimals);
    #[allow(clippy::cast_precision_loss)]
    let scaled = (value * scale as f64).round();
    let negative = scaled < 0.0;
    let magnitude = scaled.abs() as u128;
    let whole = (magnitude / u128::from(scale)).to_string();
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index).is_multiple_of(3) {
            grouped.push_str(&counter.thousands);
        }
        grouped.push(digit);
    }
    let mut text = counter.prefix.clone();
    if negative {
        text.push('-');
    }
    text.push_str(&grouped);
    if counter.decimals > 0 {
        text.push_str(&counter.point);
        let fraction = magnitude % u128::from(scale);
        let fraction = fraction.to_string();
        for _ in fraction.len()..counter.decimals as usize {
            text.push('0');
        }
        text.push_str(&fraction);
    }
    text.push_str(&counter.suffix);
    text
}
