use std::collections::BTreeMap;

use alpha2_model::{
    Animated, AnimatedPoint, Captions, Clip, ClipComposition, ClipEffect, Dash, Easing, FillRule,
    FontSizeFit, Generator, Interpolation, Keyframe, LayoutNode, LineClamp, LoopMode,
    MediaKind as ModelKind, MediaSource, Paint, RangeShape, RangeUnits, RectangleGeometry, Rgba,
    ShapeGeometry, ShapeItem, ShapeMask, StrokeItem, TextAlign, TextAnimator,
    TextAnimatorProperties, TextBackground, TextSelector, TextStyle, TimeMap, TrackKind, TrimItem,
    TrimMode, Vec2, VisualProperties,
};
use alpha2_time::{MediaTime, TimeRange};

use crate::ComposeError;
use crate::lower::{
    AnimPrim, AudioPrim, CaptionsPrim, Content, CounterContent, RevealPrim, ShapeContent, Visual,
    align_point,
};

use super::motion::{
    Fitted, Opacity, Placement, Ramp, animated, effect_param, interpolation, keys_fit, last_key,
    linear, map_animated, resolve_keys,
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
        let rect = slot.rect.inset(visual.inset);
        let (start, end) = (slot.start, slot.start + slot.len);
        let opacity = Opacity {
            base: visual.opacity,
            start,
            end,
            fade_in: visual.fade_in,
            fade_out: visual.fade_out,
            ramp: slot.ramp,
        };
        let mut lane = Lane::new(TrackKind::Video, &slot.owners, self.here());
        match &visual.content {
            Content::Video(video) => {
                let plan = video_plan(video, &visual.head.path, slot.hold, slot.len)?;
                let source = self.media_source(&video.file, ModelKind::Video, video.has_audio);
                let mut clips = Vec::new();
                match plan {
                    VideoPlan::Stretch => {
                        let mut clip = Clip::new(
                            self.clip_id(),
                            source.clone(),
                            range(start, end),
                            range(video.trim_start, video.trim_end),
                        );
                        if video.reverse {
                            clip.time_map = TimeMap::Reverse;
                        }
                        clips.push(clip);
                    }
                    VideoPlan::Loop => {
                        let mut clip = Clip::new(
                            self.clip_id(),
                            source,
                            range(start, end),
                            range(video.trim_start, video.trim_end),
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
                            let mut frozen = Clip::new(
                                self.clip_id(),
                                source,
                                range(start + play, end),
                                range(held, (held + video.frame_ticks).min(video.trim_end)),
                            );
                            frozen.time_map = TimeMap::Freeze {
                                source_time: MediaTime::from_ticks(held),
                            };
                            clips.push(frozen);
                        }
                    }
                }
                let composition = video.blur.map(|radius| self.blur_composition(radius));
                // Every clip of the node carries its zoom keys over the node's own span.
                let span = range(start, end);
                Self::zoom_fits(visual, span)?;
                for clip in &mut clips {
                    clip.visual = self.picture_visual(
                        video.size,
                        rect,
                        visual,
                        &opacity,
                        (clip.timeline_range, span),
                    );
                    clip.masks = self.picture_masks(video.size, rect, visual, span);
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
                Self::zoom_fits(visual, span)?;
                clip.visual = self.picture_visual(*size, rect, visual, &opacity, (span, span));
                clip.masks = self.picture_masks(*size, rect, visual, span);
                clip.composition =
                    blur.map(|radius| ClipComposition::new(self.blur_composition(radius)));
                lane.clips.push(clip);
            }
            Content::Shape(shape) => {
                let items = self.shape_items(shape, rect, slot.len);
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
                let whole = range(0, slot.len);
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
                let font_size = |px: f32| {
                    (px / self.short_side()).min(alpha2_model::MAX_TEXT_GENERATOR_FONT_SIZE)
                };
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
                let root = self.counter_root(counter, rect, visual, start, slot.len)?;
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
            }
        }
        for clip in &mut lane.clips {
            clip.motion_blur = visual.motion_blur;
        }
        out.visual.push(lane);
        Ok(())
    }

    /// Refuses zoom keys placed on the node's `span` past the latest time a project holds.
    fn zoom_fits(visual: &Visual, span: TimeRange) -> Result<(), ComposeError> {
        let length = span.end().ticks() - span.start().ticks();
        let last = visual.zoom.as_ref().and_then(|zoom| last_key(zoom, length));
        keys_fit([last], span, &format!("{}.zoom", visual.head.path))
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
        let (width, height) = self.canvas_px();
        let frame = self.rate.frame_start(1).map_or(1, MediaTime::ticks).max(1);
        let count = counter.count.unwrap_or(len - frame).clamp(1, len.max(1));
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
        let pixels = |value: f32| format!("{}px", value.max(0.0));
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
            "padding": constant(format!(
                "{} {} {} {}",
                pixels(rect.y),
                pixels(width - rect.x - rect.width),
                pixels(height - rect.y - rect.height),
                pixels(rect.x),
            )),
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

    /// Where a picture `size` pixels at scale 1 lies to fill `rect` as `visual` asks, with its
    /// zoom keyed over the node's `span` and its opacity over `clip`.
    fn picture_visual(
        &self,
        size: (u32, u32),
        rect: Rect,
        visual: &Visual,
        opacity: &Opacity,
        (clip, span): (TimeRange, TimeRange),
    ) -> VisualProperties {
        let (width, height) = self.canvas_px();
        let fitted = Fitted::new(size, (width, height), rect, visual.fit);
        let (x, y) = align_point(visual.align);
        let scaled = |zoom: f32| Vec2::new(fitted.scale.x * zoom, fitted.scale.y * zoom);
        let scale = match &visual.zoom {
            None => constant(fitted.scale),
            Some(AnimPrim::Value(zoom)) => constant(scaled(*zoom)),
            Some(AnimPrim::Keys(keys, sides)) => Animated::Keyframes {
                keyframes: resolve_keys(keys, span)
                    .into_iter()
                    .map(|(time, zoom, easing)| Keyframe {
                        time,
                        value: scaled(zoom),
                        interpolation: interpolation(&easing),
                    })
                    .collect(),
                before: sides.before,
                after: sides.after,
            },
        };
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

    /// The mask that crops a picture to `rect` where it overflows inside the canvas (the
    /// canvas crops the rest), keyed over the node's `span`.
    fn picture_masks(
        &self,
        size: (u32, u32),
        rect: Rect,
        visual: &Visual,
        span: TimeRange,
    ) -> Vec<ShapeMask> {
        let (width, height) = self.canvas_px();
        let fitted = Fitted::new(size, (width, height), rect, visual.fit);
        let (x, y) = align_point(visual.align);
        let full = rect == self.canvas_rect();
        let keys = match &visual.zoom {
            None => vec![(span.start(), 1.0, Easing::Linear)],
            Some(AnimPrim::Value(zoom)) => vec![(span.start(), *zoom, Easing::Linear)],
            Some(AnimPrim::Keys(keys, _)) => resolve_keys(keys, span),
        };
        let overflows = |zoom: f32| {
            fitted.displayed.0 * zoom > rect.width * 1.0001
                || fitted.displayed.1 * zoom > rect.height * 1.0001
        };
        if full || !keys.iter().any(|(_, zoom, _)| overflows(*zoom)) {
            return Vec::new();
        }
        // The part of the picture inside `rect`, in its own unit square, at zoom `zoom`.
        let visible = |zoom: f32| {
            let (u, v) = (
                (rect.width / (fitted.displayed.0 * zoom)).min(1.0),
                (rect.height / (fitted.displayed.1 * zoom)).min(1.0),
            );
            (
                fitted.in_frame(Vec2::new(x + (0.5 - x) * u, y + (0.5 - y) * v)),
                Vec2::new(u * fitted.frame_part.x, v * fitted.frame_part.y),
            )
        };
        // Exactly equal factors make no animation.
        #[allow(clippy::float_cmp)]
        let still = keys.iter().all(|(_, zoom, _)| *zoom == keys[0].1);
        let (center, size) = if still {
            let (center, size) = visible(keys[0].1);
            (AnimatedPoint::Constant { value: center }, constant(size))
        } else {
            // The visible part shrinks as one over the zoom; eight linear pieces per key span
            // follow it closely enough.
            let steps = 8_i64;
            let mut samples = Vec::with_capacity(keys.len() * 8 + 1);
            for pair in keys.windows(2) {
                let ((start, from, easing), (end, to, _)) = (&pair[0], &pair[1]);
                let length = end.ticks() - start.ticks();
                #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                for step in 0..steps {
                    let progress = easing.apply(step as f64 / steps as f64) as f32;
                    let time = MediaTime::from_ticks(start.ticks() + length * step / steps);
                    samples.push((time, visible(from + (to - from) * progress)));
                }
            }
            let (end, last, _) = keys[keys.len() - 1];
            samples.push((end, visible(last)));
            (
                AnimatedPoint::from(Animated::keyed(
                    samples
                        .iter()
                        .map(|(time, (center, _))| linear(*time, *center))
                        .collect(),
                )),
                Animated::keyed(
                    samples
                        .iter()
                        .map(|(time, (_, size))| linear(*time, *size))
                        .collect(),
                ),
            )
        };
        vec![ShapeMask {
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
        }]
    }

    pub(super) fn emit_captions(
        &mut self,
        captions: &CaptionsPrim,
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let end = slot.start + slot.len;
        let cues = captions
            .cues
            .iter()
            .filter_map(|cue| {
                let start = slot.start + cue.timeline_range.start().ticks();
                let stop = (slot.start + cue.timeline_range.end().ticks()).min(end);
                (start < stop).then(|| {
                    // The cue as given, moved to its place and cut at the slot's end.
                    let mut placed = cue.clone();
                    placed.timeline_range = range(start, stop);
                    crate::lower::clip_runs(&mut placed);
                    placed
                })
            })
            .collect::<Vec<_>>();
        if let Some((center, bar_height, color)) = captions.bar {
            let (width, _) = self.canvas_px();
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
                    value: Vec2::new(0.5, center),
                },
                anchor: Vec2::new(0.5, 0.5),
                scale: constant(Vec2::new(1.0, bar_height)),
                rotation_degrees: constant(0.0),
                opacity: constant(color.alpha),
            };
            let _ = width;
            let mut lane = Lane::new(TrackKind::Video, &slot.owners, self.here());
            lane.clips.push(clip);
            out.visual.push(lane);
        }
        // Overlapping cues take a track each, as a caption track shows one at a time.
        // A row holds as many cues as a track does; past that the cues take another row.
        let rows = alpha2_model::caption_rows(&cues)
            .map_err(|error| ComposeError::new(&captions.head.path, error.to_string()))?;
        for row in rows {
            let mut lane = Lane::new(TrackKind::Caption, &slot.owners, self.here());
            lane.captions = Some(Captions {
                from_words: None,
                speaker_label: None,
                style: captions.style.clone(),
                styles: captions.styles.clone(),
                cues: row,
            });
            out.visual.push(lane);
        }
        Ok(())
    }

    pub(super) fn emit_audio(&mut self, audio: &AudioPrim, slot: &Slot, out: &mut Lanes) {
        let source = self.media_source(&audio.file, ModelKind::Audio, true);
        let natural = audio.trim_end - audio.trim_start;
        let looped = audio.looped && slot.len > natural;
        let play = if looped {
            slot.len
        } else {
            slot.len.min(natural)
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
    let length =
        |anim: &AnimPrim<f32>| map_animated(animated(anim, whole), |value| place.length(value));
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
