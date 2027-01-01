use std::collections::{BTreeMap, BTreeSet};

use alpha2_layout::LayoutMeasurer;
use alpha2_media::SourceId;
use alpha2_model::{
    Animated, AnimatedPoint, Clip, Composition, Generator, Keyframe, LayoutNode, LineClamp,
    MediaKind as ModelKind, MediaSource, NodeOp, Overflow, Paint, Rgba, TrackKind, Vec2,
    VisualProperties,
};
use alpha2_text::{TextRasterError, TextRasterizer};
use alpha2_time::MediaTime;
use serde_json::json;

use crate::ComposeError;
use crate::lower::{
    AnimPrim, BoxContent, BoxPrim, BoxTree, Content, Coverage, CoveragePrim, GeometryPrim, Head,
    MaskShapePrim, Prim, StackPrim, Visual, align_point,
};

use super::assemble::issue_text;
use super::group::Graph;
use super::motion::{Opacity, Placement, interpolation, resolve_keys, windowed};
use super::visual::{reveal_animator, shape_items_placed};
use super::written;
use super::{Context, Lane, Lanes, Rect, Slot, constant, range, track_extent};

impl Context<'_> {
    pub(super) fn layout_with_images(
        &mut self,
        root: &LayoutNode,
        inputs: &[crate::lower::LayoutInput],
        slot: &Slot,
        out: &mut Lanes,
        path: &str,
    ) -> Result<SourceId, ComposeError> {
        let mut graph = Graph::default();
        let mut shown = BTreeMap::new();
        for input in inputs {
            let at = input.prim.head().path.clone();
            let node = if let Some((file, (picture_width, picture_height))) =
                &input.still_image_and_size
            {
                let source = self.media_source(file, ModelKind::Image, false);
                if let Some(record) = self.sources.get_mut(&source) {
                    record.fingerprint.get_or_insert_default().streams =
                        Some(alpha2_model::StreamTopology {
                            video: Some(alpha2_model::VideoStreamShape::new(
                                *picture_width,
                                *picture_height,
                                None,
                            )),
                            audio: None,
                        });
                }
                graph.add(NodeOp::Media {
                    source_id: source,
                    start: MediaTime::ZERO,
                    frame_interpolation: alpha2_model::FrameInterpolation::Hold,
                    time_map: None,
                })
            } else {
                let canvas = Slot::whole(slot.len, self.canvas_rect(), slot.owners.clone());
                let stack = StackPrim {
                    head: Head {
                        path: at.clone(),
                        ..Head::default()
                    },
                    children: vec![input.prim.clone()],
                    inset: [0.0; 4],
                    grid: None,
                };
                let mut lanes = Lanes::default();
                self.emit_stack(&stack, &canvas, &mut lanes)?;
                self.move_sound(&lanes, slot.start, out);
                self.group_picture(&mut graph, &lanes, slot.len, &at)?
            };
            shown.insert(input.name.clone(), Some(node));
        }
        let output = graph.add(NodeOp::Generator {
            generator: Generator::Layout {
                root: Box::new(root.clone()),
            },
            inputs: shown,
        });
        if graph.nodes.len() > alpha2_model::MAX_COMPOSITION_NODES {
            return Err(ComposeError::new(
                path,
                format!(
                    "it draws its inputs with {} composition nodes, and a composition holds at \
                     most {}",
                    graph.nodes.len(),
                    alpha2_model::MAX_COMPOSITION_NODES
                ),
            ));
        }
        let id = self.composition_id("layout");
        let mut composition = Composition::new(id.clone());
        composition.nodes = graph.nodes;
        composition.output = Some(output);
        self.add_composition(composition);
        let source = self.source_id();
        let mut shown = MediaSource::new(source.clone(), "", ModelKind::Composition);
        shown.composition = Some(id);
        self.add_source(shown);
        Ok(source)
    }

    /// Draws a box as layout segments in paint order, each placed child in its measured place
    /// between the segment under it and the one over it.
    #[inline(never)]
    pub(super) fn emit_box(
        &mut self,
        node: &BoxPrim,
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let path = node.head.path.clone();
        let rect = slot.rect.inset(node.inset, &node.head.path)?;
        let [top, right, bottom, left] = rect.margins(self.canvas_px(), &path)?;
        let mut build = BoxBuild::default();
        let around = Around {
            boxes: vec![0],
            owners: BTreeSet::new(),
        };
        let mut inner = self.box_json(&node.tree, (slot.own, slot.len), &mut build, &around)?;
        inner["flex_grow"] = json!(1);
        // The layout picture is the canvas; the root's padding puts the box in `rect`.
        let root = json!({
            "padding": format!("{top}px {right}px {bottom}px {left}px"),
            "children": [inner],
        });
        let mut root = root;
        normalize_layout(&mut root, slot.own, "root")
            .map_err(|error| written::refusal(&node.tree, &error))?;
        let root: LayoutNode = crate::de::from_value(root).map_err(|error| {
            ComposeError::new(&written::written(&node.tree, &error.path), error.message)
        })?;
        self.layout_fits(&root, &node.tree, false)?;
        if build.places.is_empty() {
            self.box_clip(root, rect, slot, out);
            return Ok(());
        }
        let bounds = self.measure_box(&root, slot, &build, &path)?;
        let nodes = preorder(&root);
        let painted = nodes
            .iter()
            .map(|node| {
                node.background.is_some()
                    || node.border.is_some()
                    || node.text.is_some()
                    || node.shape.is_some()
            })
            .collect::<Vec<_>>();
        let marks = build
            .places
            .iter()
            .map(|place| place.index)
            .collect::<Vec<_>>();
        for segment in 0..=marks.len() {
            let low = segment.checked_sub(1).map_or(0, |index| marks[index] + 1);
            let high = marks.get(segment).copied().unwrap_or(painted.len());
            if painted[low.min(high)..high].iter().any(|paints| *paints) {
                let mut layer = root.clone();
                hide_outside(&mut layer, &mut 0, low..high);
                self.layout_fits(&layer, &node.tree, true)?;
                self.box_clip(layer, rect, slot, out);
            }
            if let Some(place) = build.places.get(segment) {
                self.emit_place(place, &nodes, &bounds, slot, out)?;
            }
        }
        Ok(())
    }

    /// Makes the project last `total`: when its content ends earlier, a transparent picture on a
    /// lane under everything lasts from that end to `total`.
    pub(super) fn fill_to(&mut self, lanes: &mut Lanes, total: i64, length_path: &str) {
        let latest = lanes
            .visual
            .iter()
            .chain(&lanes.audio)
            .filter_map(|lane| {
                let (_, end) = lane
                    .raw
                    .as_ref()
                    .map_or_else(|| lane.extent(), track_extent)?;
                Some(end)
            })
            .max()
            .unwrap_or(0);
        if latest >= total {
            return;
        }
        self.here.push(length_path.to_owned());
        let source = self.generated_source(Generator::Fill {
            paint: Paint::Solid {
                color: Rgba::new(0.0, 0.0, 0.0, 0.0),
            },
        });
        let clip = Clip::new(
            self.clip_id(),
            source,
            range(latest, total),
            range(0, total - latest),
        );
        let mut lane = Lane::new(TrackKind::Video, &BTreeSet::new(), self.here());
        lane.clips.push(clip);
        self.here.pop();
        lanes.visual.insert(0, lane);
    }

    fn layout_fits(
        &self,
        root: &LayoutNode,
        tree: &BoxTree,
        segment: bool,
    ) -> Result<(), ComposeError> {
        let layout = Generator::Layout {
            root: Box::new(root.clone()),
        };
        layout
            .validate_on(self.width, self.height)
            .map_err(|issue| match issue {
                alpha2_model::GeneratorIssue::Layout(issue)
                    if segment && issue.problem == alpha2_model::LayoutProblem::TooManyIsolated =>
                {
                    ComposeError::new(
                        &tree.path,
                        format!(
                            "a box with a picture hides the leaves on the other side of it, and \
                         holds at most {} of them",
                            alpha2_model::MAX_LAYOUT_ISOLATED - 1
                        ),
                    )
                }
                alpha2_model::GeneratorIssue::Layout(issue) => {
                    use alpha2_model::LayoutProblem as Problem;
                    let at = match issue.problem {
                        Problem::GridFieldOnFlex(field)
                        | Problem::FlexFieldOnGrid(field)
                        | Problem::FlexItemFieldInGrid(field)
                        | Problem::GridItemFieldInFlex(field) => format!("{}.{field}", issue.at),
                        _ => issue.at,
                    };
                    ComposeError::new(&written::written(tree, &at), issue.problem.to_string())
                }
                issue => ComposeError::new(&tree.path, issue_text(&issue)),
            })
    }

    /// One layout generator over the whole canvas, with the box's opacity and motion.
    fn box_clip(&mut self, root: LayoutNode, rect: Rect, slot: &Slot, out: &mut Lanes) {
        let (start, end) = (slot.start, slot.start + slot.len);
        let source = self.generated_source(Generator::Layout {
            root: Box::new(root),
        });
        let mut clip = Clip::new(
            self.clip_id(),
            source,
            range(start, end),
            range(0, slot.len),
        );
        let opacity = Opacity {
            base: 1.0,
            start,
            end,
            fade_in: 0,
            fade_out: 0,
        };
        clip.visual.opacity = opacity.animation(clip.timeline_range);
        if !slot.motions.is_empty() {
            let center = rect.center(self.canvas_px());
            clip.visual.position = AnimatedPoint::Constant { value: center };
            clip.visual.anchor = center;
            let whole = clip.timeline_range;
            self.apply_motion(&mut clip.visual, &opacity, &slot.motions, whole);
        }
        let mut lane = Lane::new(TrackKind::Video, &slot.owners, self.here());
        lane.clips.push(clip);
        out.visual.push(lane);
    }

    /// Every node's place at the box's start, refusing a placed child or an ancestor of one that
    /// moves, resizes or is drawn changed.
    fn measure_box(
        &self,
        root: &LayoutNode,
        slot: &Slot,
        build: &BoxBuild,
        path: &str,
    ) -> Result<Vec<alpha2_layout::NodeBounds>, ComposeError> {
        // Without fonts, a box without text is still measured; its text, if any, is refused.
        let empty;
        let rasterizer = if let Some(rasterizer) = &self.measurer {
            rasterizer
        } else {
            empty = TextRasterizer::empty();
            &empty
        };
        let size = alpha2_layout::PictureSize::new(self.width, self.height)
            .map_err(|_| ComposeError::new(path, "the canvas is too large for a layout"))?;
        let canvas = (self.width, self.height);
        let mut measurer = LayoutMeasurer::new(rasterizer, root, size, canvas);
        let refused = |error: TextRasterError| {
            if self.measurer.is_none() {
                ComposeError::new(
                    path,
                    "a box with text and pictures in it is measured with fonts; pass them",
                )
            } else {
                ComposeError::new(path, error.to_string())
            }
        };
        let moving = |place: &Place| {
            ComposeError::new(
                &place.path,
                "a picture's place in a box keeps still: its size and position do not change",
            )
        };
        let first = measurer.measure(MediaTime::ZERO).map_err(refused)?.nodes;
        let nodes = preorder(root);
        for place in &build.places {
            for &index in &place.ancestors {
                let node = nodes[index];
                let drawn_as_laid = node.opacity.is_none()
                    && node.translate.is_none()
                    && node.scale.is_none()
                    && node.rotation_degrees.is_none()
                    && node.blend_mode.is_none()
                    && node.clip_path.is_none();
                if !drawn_as_laid {
                    return Err(ComposeError::new(
                        &place.path,
                        "a box with a picture in it is not faded, moved, blended or cut as one; \
                         put the box in a `group`",
                    ));
                }
            }
        }
        let canvas = self.canvas_px();
        let mut still_at = |ticks: i64| {
            let borders = measurer
                .borders(MediaTime::from_ticks(ticks))
                .map_err(refused)?;
            moved_place(&build.places, &first, &borders, canvas)
                .map_or(Ok(()), |place| Err(moving(place)))
        };
        let last = (slot.len - 1).max(0);
        still_at(last)?;
        let (from, to) = match LayoutChange::of(root) {
            LayoutChange::None => return Ok(first),
            LayoutChange::BetweenHeldKeys { first, last } => {
                (first.clamp(0, slot.len), last.clamp(0, slot.len))
            }
            LayoutChange::Anywhere => (0, slot.len),
        };
        let frames = self
            .frames_between(slot.start, from, to.min(last))
            .filter(|frames| frames.end - frames.start <= MAX_BOX_MEASURE_FRAMES)
            .ok_or_else(|| {
                ComposeError::new(
                    path,
                    format!(
                        "its layout changes beside a picture over more than \
                         {MAX_BOX_MEASURE_FRAMES} frames, which a box measures one by one; \
                         shorten the change, or keep the picture out of the box"
                    ),
                )
            })?;
        for frame in frames {
            let Some(frame_start) = self.rate.frame_start(frame) else {
                continue;
            };
            let tick = frame_start.ticks() - slot.start;
            if tick != 0 && tick != last {
                still_at(tick)?;
            }
        }
        Ok(first)
    }

    fn frames_between(&self, start: i64, from: i64, to: i64) -> Option<std::ops::Range<i64>> {
        let low = MediaTime::from_ticks(start.checked_add(from)?);
        let high = MediaTime::from_ticks(start.checked_add(to)?);
        let mut first = self.rate.frame_at_or_before(low)?;
        if self.rate.frame_start(first)? < low {
            first = first.checked_add(1)?;
        }
        let end = self.rate.frame_at_or_before(high)?.checked_add(1)?;
        Some(first..end.max(first))
    }

    /// A placed child, drawn in its measured border box and clipped to its rounded corners and
    /// to the boxes around it that hide their overflow.
    fn emit_place(
        &mut self,
        place: &Place,
        nodes: &[&LayoutNode],
        bounds: &[alpha2_layout::NodeBounds],
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let (width, height) = self.canvas_px();
        let px = |rect: &alpha2_layout::CanvasRect| Rect {
            x: rect.left * width,
            y: rect.top * height,
            width: (rect.right - rect.left) * width,
            height: (rect.bottom - rect.top) * height,
        };
        let own = px(&bounds[place.index].border);
        let shorter = own.width.min(own.height).max(1.0);
        let radius = self.still_radius(nodes[place.index], place)?;
        let clips = place
            .ancestors
            .iter()
            .filter(|&&index| nodes[index].overflow == Some(Overflow::Hidden))
            .map(|&index| {
                let (border, padding) = (px(&bounds[index].border), px(&bounds[index].padding));
                let inside_border =
                    self.still_radius(nodes[index], place)? - (padding.x - border.x);
                Ok((padding, inside_border.max(0.0)))
            })
            .collect::<Result<Vec<_>, ComposeError>>()?;
        let mut shapes = Vec::new();
        if radius > 0.0 || !clips.is_empty() {
            shapes.push(MaskShapePrim {
                geometry: GeometryPrim::Rect {
                    center: AnimPrim::Value([0.5, 0.5]),
                    size: AnimPrim::Value([1.0, 1.0]),
                    corner: AnimPrim::Value(radius / shorter),
                    rotation: AnimPrim::Value(0.0),
                },
                mode: alpha2_model::MaskMode::Add,
                feather: AnimPrim::Value(0.0),
                invert: false,
            });
        }
        for (clip, radius) in clips {
            shapes.push(MaskShapePrim {
                geometry: GeometryPrim::Rect {
                    center: AnimPrim::Value([
                        (clip.x + clip.width / 2.0 - own.x) / own.width.max(1.0),
                        (clip.y + clip.height / 2.0 - own.y) / own.height.max(1.0),
                    ]),
                    size: AnimPrim::Value([
                        clip.width / own.width.max(1.0),
                        clip.height / own.height.max(1.0),
                    ]),
                    corner: AnimPrim::Value(radius / shorter),
                    rotation: AnimPrim::Value(0.0),
                },
                mode: alpha2_model::MaskMode::Intersect,
                feather: AnimPrim::Value(0.0),
                invert: false,
            });
        }
        let child = if shapes.is_empty() {
            place.prim.clone()
        } else {
            Prim::Coverage(Box::new(CoveragePrim {
                number: place.coverage,
                head: Head {
                    path: place.path.clone(),
                    ..Head::default()
                },
                inset: [0.0; 4],
                content: place.prim.clone(),
                by: Coverage::Mask(shapes),
            }))
        };
        let stack = StackPrim {
            head: Head {
                path: place.path.clone(),
                ..Head::default()
            },
            children: vec![child],
            inset: [0.0; 4],
            grid: None,
        };
        let placed = Slot {
            rect: own,
            owners: slot.owners.union(&place.owners).cloned().collect(),
            ..slot.clone()
        };
        self.emit_stack(&stack, &placed, out)
    }

    /// A box as layout JSON, numbering its nodes in paint order and noting placed children.
    fn box_json(
        &mut self,
        tree: &BoxTree,
        (own, len): (i64, i64),
        build: &mut BoxBuild,
        around: &Around,
    ) -> Result<serde_json::Value, ComposeError> {
        let index = build.next();
        let mut node = serde_json::Map::from_iter(tree.css.clone());
        let unit = Placement::new(
            Rect {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
            (1.0, 1.0),
        );
        if let Some(paint) = &tree.background {
            node.insert("background".to_owned(), to_json(&unit.paint(paint)));
        }
        if let Some((width, paint)) = &tree.border {
            node.insert(
                "border".to_owned(),
                json!({"width": width, "paint": to_json(&unit.paint(paint))}),
            );
        }
        let mut around = around.clone();
        around.boxes.push(index);
        around.owners.extend(tree.id.clone());
        let mut children = Vec::with_capacity(tree.children.len());
        for kid in &tree.children {
            let mut child = match &kid.content {
                BoxContent::Tree(inner) => self.box_json(inner, (own, len), build, &around)?,
                BoxContent::Native(visual) => {
                    build.next();
                    self.native_json(visual, (own, len))
                }
                BoxContent::Foreign(prim, coverage) => {
                    let place = build.next();
                    let mut placeholder = json!({});
                    if let Prim::Visual(visual) = prim
                        && let Some((w, h)) = self.picture_size(visual)
                        && !kid.item.contains_key("aspect_ratio")
                        && takes_its_picture_ratio(&tree.css, &kid.item)
                    {
                        #[allow(clippy::cast_precision_loss)]
                        let ratio = w as f32 / h.max(1) as f32;
                        placeholder["aspect_ratio"] = json!(ratio);
                    }
                    build.places.push(Place {
                        index: place,
                        ancestors: around.boxes.clone(),
                        owners: around.owners.clone(),
                        path: prim.head().path.clone(),
                        prim: prim.clone(),
                        coverage: *coverage,
                    });
                    placeholder
                }
            };
            if let Some(object) = child.as_object_mut() {
                if matches!(kid.content, BoxContent::Native(_))
                    && let Some(field) = ["opacity", "translate", "scale"]
                        .into_iter()
                        .find(|field| object.contains_key(*field) && kid.item.contains_key(*field))
                {
                    return Err(ComposeError::new(
                        &format!("{}.box.{field}", kid.path),
                        format!(
                            "`{field}` would replace what the node's own opacity, times, fades \
                             and motions make of it; put the node in a box of its own and give \
                             it to that box"
                        ),
                    ));
                }
                object.extend(kid.item.clone());
            }
            children.push(child);
        }
        node.insert("children".to_owned(), serde_json::Value::Array(children));
        Ok(serde_json::Value::Object(node))
    }

    fn still_radius(&self, node: &LayoutNode, place: &Place) -> Result<f32, ComposeError> {
        match &node.border_radius {
            None => Ok(0.0),
            Some(Animated::Constant { value }) => {
                Ok(value.fraction(self.short_side()) * self.short_side())
            }
            Some(_) => Err(ComposeError::new(
                &place.path,
                "the corners of a picture's place, and of the boxes that cut it, keep still",
            )),
        }
    }

    /// The pixel size of a picture node's file, if it shows one.
    fn picture_size(&self, visual: &Visual) -> Option<(u32, u32)> {
        match &visual.content {
            Content::Video(video) => self
                .facts
                .media
                .get(&video.file)
                .and_then(|facts| Some((facts.width?, facts.height?))),
            Content::Image { size, .. } => Some(*size),
            _ => None,
        }
    }

    /// What a text, shape or color leaf draws, as layout fields.
    fn leaf_json(visual: &Visual, len: i64) -> serde_json::Value {
        match &visual.content {
            Content::Text(text) => {
                let (x, _) = align_point(visual.align);
                json!({
                    "text": text.text,
                    "font_size": format!("{}px", text.font_px),
                    "font_family": text.family,
                    "fill": to_json(&Paint::Solid { color: text.color }),
                    "text_align": if x < 0.25 { "start" } else if x > 0.75 { "end" } else { "center" },
                    "strokes": to_json(&text.strokes),
                    "shadows": to_json(&text.shadows),
                    "line_clamp": text.ellipsis.clone().map(|block_ellipsis| to_json(&LineClamp {
                        max_lines: text.max_lines,
                        block_ellipsis,
                    })),
                    "font_size_fit": text.fit.map(|(min, max)| json!({
                        "min": format!("{min}px"),
                        "max": format!("{max}px"),
                    })),
                    "background": text.background.map(|color| to_json(&Paint::Solid { color })),
                    // A text style's background pads 0.3 em at the sides; the line box pads
                    // above and below.
                    "padding": text.background.map(|_| format!(
                        "{}px {}px",
                        0.05 * text.font_px,
                        0.3 * text.font_px
                    )),
                    "text_animators": text.reveal.as_ref().map(|reveal| vec![to_json(&reveal_animator(reveal, text.font_px, len))]),
                })
            }
            Content::Shape(shape) => {
                let unit = Placement::new(
                    Rect {
                        x: 0.0,
                        y: 0.0,
                        width: 1.0,
                        height: 1.0,
                    },
                    (1.0, 1.0),
                );
                json!({"shape": {"items": to_json(&shape_items_placed(shape, unit, len))}})
            }
            Content::Color(color) => {
                json!({"background": to_json(&Paint::Solid { color: *color })})
            }
            _ => json!({}),
        }
    }

    /// Text, a shape or a color as a layout leaf, shown over its own time of the box with its
    /// fades and motions as the leaf's opacity, translation and scale.
    fn native_json(&mut self, visual: &Visual, (own, len): (i64, i64)) -> serde_json::Value {
        let mut node = Self::leaf_json(visual, own);
        if let Some(object) = node.as_object_mut() {
            object.retain(|_, value| !value.is_null());
        }
        let start = visual.head.at.unwrap_or(0).clamp(0, own);
        let end = match visual.head.duration {
            Some(duration) if start + duration < own => start + duration,
            _ => len,
        };
        let mut timing = Slot {
            start,
            ..Slot::whole(end - start, self.canvas_rect(), BTreeSet::new())
        };
        self.resolve_motion(&visual.head, None, &mut timing);
        let opacity = Opacity {
            base: visual.opacity,
            start,
            end,
            fade_in: visual.fade_in,
            fade_out: visual.fade_out,
        };
        let center = Vec2::new(0.5, 0.5);
        let mut moved = VisualProperties {
            position: AnimatedPoint::Constant { value: center },
            anchor: center,
            ..VisualProperties::default()
        };
        let shown = range(start, end);
        moved.opacity = opacity.animation(shown);
        if !timing.motions.is_empty() {
            self.apply_motion(&mut moved, &opacity, &timing.motions, shown);
        }
        let visible = windowed(&moved.opacity, start, end, len);
        if visible != constant(1.0) {
            node["opacity"] = to_json(&visible);
        }
        let (width, height) = self.canvas_px();
        let position = match &moved.position {
            AnimatedPoint::Constant { value } => Animated::Constant { value: *value },
            AnimatedPoint::Data(binding) => Animated::Data(binding.clone()),
            AnimatedPoint::Split { channels } => Animated::Split {
                channels: channels.clone(),
            },
            AnimatedPoint::Path(motion) => Animated::Constant {
                value: motion
                    .path
                    .subpaths
                    .first()
                    .and_then(|subpath| subpath.vertices.first())
                    .map(|vertex| vertex.point)
                    .unwrap_or_default(),
            },
            AnimatedPoint::Keyframes { keyframes, .. } => Animated::keyed(
                keyframes
                    .iter()
                    .map(|keyframe| Keyframe {
                        time: keyframe.time,
                        value: keyframe.value,
                        interpolation: keyframe.interpolation.clone(),
                    })
                    .collect(),
            ),
        };
        let travel = position.map(
            |point: &Vec2| json!({"x": format!("{}px", (point.x - 0.5) * width), "y": format!("{}px", (point.y - 0.5) * height)}),
        );
        if !matches!(&moved.position, AnimatedPoint::Constant { value } if *value == center) {
            node["translate"] = to_json(&travel);
        }
        if moved.scale != constant(Vec2::new(1.0, 1.0)) {
            node["scale"] = to_json(&moved.scale);
        }
        node
    }
}

type BoxFields = BTreeMap<String, serde_json::Value>;

fn takes_its_picture_ratio(container: &BoxFields, item: &BoxFields) -> bool {
    let set =
        |fields: &BoxFields, name: &str| fields.get(name).filter(|value| !value.is_null()).cloned();
    let (width, height) = (set(item, "width"), set(item, "height"));
    let misses_width = match (&width, &height) {
        (None, None) => return true,
        (Some(_), Some(_)) => return false,
        (None, Some(_)) => true,
        (Some(_), None) => false,
    };
    let is_stretched = |of_item: &str, of_container: &str| {
        let align = set(item, of_item).or_else(|| set(container, of_container));
        align.is_none_or(|align| align == "stretch")
    };
    if set(container, "display").is_some_and(|display| display == "grid") {
        return if misses_width {
            !is_stretched("justify_self", "justify_items")
        } else {
            !is_stretched("align_self", "align_items")
        };
    }
    let direction = set(container, "flex_direction");
    let is_column = direction.is_some_and(|direction| {
        direction
            .as_str()
            .is_some_and(|direction| direction.starts_with("column"))
    });
    let misses_main = misses_width != is_column;
    if misses_main {
        let flexes = set(item, "flex_grow").is_some_and(|grow| grow != 0);
        return !flexes && set(item, "flex_basis").is_none();
    }
    let is_percentage = width.is_some_and(|width| width.to_string().contains('%'));
    !is_stretched("align_self", "align_items") || !is_column && !is_percentage
}

#[derive(Default)]
struct BoxBuild {
    count: usize,
    places: Vec<Place>,
}

#[derive(Clone)]
struct Around {
    boxes: Vec<usize>,
    owners: BTreeSet<String>,
}

impl BoxBuild {
    /// The next node's number; the root is 0 and the box 1.
    fn next(&mut self) -> usize {
        self.count += 1;
        self.count
    }
}

/// A child a box places and draws in its measured box.
struct Place {
    index: usize,
    ancestors: Vec<usize>,
    path: String,
    prim: Prim,
    coverage: u32,
    owners: BTreeSet<String>,
}

/// A layout tree's nodes in paint order.
fn preorder(root: &LayoutNode) -> Vec<&LayoutNode> {
    let mut nodes = vec![root];
    let mut index = 0;
    while index < nodes.len() {
        let node = nodes[index];
        let at = index + 1;
        let mut children = node.children.iter().collect::<Vec<_>>();
        // Depth first: a node's children come right after it.
        let tail = nodes.split_off(at);
        nodes.append(&mut children);
        nodes.extend(tail);
        index += 1;
    }
    nodes
}

/// Makes every node outside `keep` paint nothing without moving anything: leaves turn
/// transparent, boxes drop their background and border paint.
fn hide_outside(node: &mut LayoutNode, counter: &mut usize, keep: std::ops::Range<usize>) {
    let index = *counter;
    *counter += 1;
    if !keep.contains(&index) {
        if node.children.is_empty() {
            node.opacity = Some(constant(0.0));
        } else {
            node.background = None;
            if let Some(border) = &mut node.border {
                border.paint = constant(Paint::Solid {
                    color: Rgba::new(0.0, 0.0, 0.0, 0.0),
                });
            }
        }
    }
    for child in &mut node.children {
        hide_outside(child, counter, keep.clone());
    }
}

const MAX_BOX_MEASURE_FRAMES: i64 = 18_000;

fn moved_place<'a>(
    places: &'a [Place],
    first: &[alpha2_layout::NodeBounds],
    now: &[alpha2_layout::CanvasRect],
    (width, height): (f32, f32),
) -> Option<&'a Place> {
    places.iter().find(|place| {
        place.ancestors.iter().chain([&place.index]).any(|&index| {
            let (was, now) = (&first[index].border, &now[index]);
            [
                (was.left, now.left, width),
                (was.right, now.right, width),
                (was.top, now.top, height),
                (was.bottom, now.bottom, height),
            ]
            .into_iter()
            .any(|(was, now, scale)| ((now - was) * scale).abs() > STILL_PLACE_PX)
        })
    })
}

const STILL_PLACE_PX: f32 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayoutChange {
    None,
    BetweenHeldKeys { first: i64, last: i64 },
    Anywhere,
}

impl LayoutChange {
    fn of(root: &LayoutNode) -> Self {
        let mut change = Self::None;
        change.walk(root);
        change
    }

    fn walk(&mut self, node: &LayoutNode) {
        for field in [&node.column_gap, &node.gap, &node.row_gap, &node.font_size] {
            self.add(field.as_ref());
        }
        for field in [
            &node.flex_basis,
            &node.height,
            &node.max_height,
            &node.max_width,
            &node.min_height,
            &node.min_width,
            &node.width,
        ] {
            self.add(field.as_ref());
        }
        for field in [&node.flex_grow, &node.flex_shrink] {
            self.add(field.as_ref());
        }
        for field in [&node.margin, &node.padding] {
            self.add(field.as_ref());
        }
        self.add(node.text.as_ref());
        if let Some(border) = &node.border {
            self.add(Some(&border.width));
        }
        if let Some(inset) = &node.inset {
            for side in [&inset.left, &inset.top, &inset.right, &inset.bottom] {
                self.add(side.as_ref());
            }
        }
        for child in &node.children {
            self.walk(child);
        }
    }

    fn add<T: PartialEq>(&mut self, field: Option<&Animated<T>>) {
        let change = match field {
            None | Some(Animated::Constant { .. }) => return,
            Some(Animated::Keyframes {
                keyframes,
                before,
                after,
            }) => {
                let curved = keyframes.iter().any(|key| {
                    matches!(
                        key.interpolation,
                        alpha2_model::Interpolation::ValueBezier(_)
                    )
                });
                let (Some(head), Some(tail)) = (keyframes.first(), keyframes.last()) else {
                    return;
                };
                if !curved && keyframes.iter().all(|key| key.value == head.value) {
                    return;
                }
                if before.is_hold() && after.is_hold() {
                    Self::BetweenHeldKeys {
                        first: head.time.ticks(),
                        last: tail.time.ticks(),
                    }
                } else {
                    Self::Anywhere
                }
            }
            Some(_) => Self::Anywhere,
        };
        *self = match (*self, change) {
            (Self::None, change) | (change, Self::None) => change,
            (
                Self::BetweenHeldKeys { first, last },
                Self::BetweenHeldKeys { first: a, last: b },
            ) => Self::BetweenHeldKeys {
                first: first.min(a),
                last: last.max(b),
            },
            _ => Self::Anywhere,
        };
    }
}

/// The layout box fields that animate.
const ANIMATED_LAYOUT_FIELDS: [&str; 22] = [
    "background",
    "border_radius",
    "column_gap",
    "flex_basis",
    "flex_grow",
    "flex_shrink",
    "font_size",
    "gap",
    "height",
    "margin",
    "max_height",
    "max_width",
    "min_height",
    "min_width",
    "opacity",
    "padding",
    "rotation_degrees",
    "row_gap",
    "scale",
    "text",
    "translate",
    "width",
];

/// Writes every animated field of a layout tree as the engine reads it: a bare value as a
/// constant, a compose ramp or keys as keyframes over `0..len`, an engine animation as it is.
fn normalize_layout(
    node: &mut serde_json::Value,
    len: i64,
    path: &str,
) -> Result<(), ComposeError> {
    let Some(object) = node.as_object_mut() else {
        return Ok(());
    };
    for field in ANIMATED_LAYOUT_FIELDS {
        if let Some(value) = object.get_mut(field) {
            *value = layout_animation(value.take(), len, &format!("{path}.{field}"))?;
        }
    }
    if let Some(border) = object
        .get_mut("border")
        .and_then(serde_json::Value::as_object_mut)
    {
        for field in ["width", "paint"] {
            if let Some(value) = border.get_mut(field) {
                *value = layout_animation(value.take(), len, &format!("{path}.border.{field}"))?;
            }
        }
    }
    if let Some(children) = object
        .get_mut("children")
        .and_then(serde_json::Value::as_array_mut)
    {
        for (index, child) in children.iter_mut().enumerate() {
            normalize_layout(child, len, &format!("{path}.children[{index}]"))?;
        }
    }
    Ok(())
}

fn layout_animation(
    value: serde_json::Value,
    len: i64,
    path: &str,
) -> Result<serde_json::Value, ComposeError> {
    let object = value.as_object();
    if value.is_null() || object.is_some_and(|object| object.contains_key("mode")) {
        return Ok(value);
    }
    if !object.is_some_and(|object| object.contains_key("from") || object.contains_key("keys")) {
        return Ok(json!({"mode": "constant", "value": value}));
    }
    let anim: crate::spec::Anim<serde_json::Value> = crate::de::from_value(value)
        .map_err(|error| ComposeError::new(&crate::de::join(path, &error.path), error.message))?;
    Ok(match Context::anim(path, &anim, |_| true)? {
        AnimPrim::Value(value) => json!({"mode": "constant", "value": value}),
        AnimPrim::Keys(keys, sides) => {
            let mut keyed = json!({
                "mode": "keyframes",
                "keyframes": resolve_keys(&keys, range(0, len))
                    .into_iter()
                    .map(|(time, value, easing)| json!({
                        "time": time.ticks(),
                        "value": value,
                        "interpolation": to_json(&interpolation(&easing)),
                    }))
                    .collect::<Vec<_>>(),
            });
            for (name, side) in [("before", sides.before), ("after", sides.after)] {
                if !side.is_hold() {
                    keyed[name] = to_json(&side);
                }
            }
            keyed
        }
    })
}

/// The primitives a box's length depends on: its placed children and its leaves.
pub(super) fn box_prims(tree: &BoxTree) -> Vec<Prim> {
    tree.children
        .iter()
        .flat_map(|kid| match &kid.content {
            BoxContent::Tree(inner) => box_prims(inner),
            BoxContent::Native(visual) => vec![Prim::Visual(visual.clone())],
            BoxContent::Foreign(prim, _) => vec![prim.clone()],
        })
        .collect()
}

fn to_json<T: serde::Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).expect("a model value serializes")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(node: serde_json::Value) -> LayoutChange {
        LayoutChange::of(&serde_json::from_value(node).expect("a layout node"))
    }

    #[test]
    fn keyed_insets_and_data_bindings_change_a_layout() {
        let held = json!({"mode": "keyframes", "keyframes": [
            {"time": 10, "value": "0px", "interpolation": {"type": "linear"}},
            {"time": 20, "value": "5px", "interpolation": {"type": "linear"}},
        ]});
        for side in ["left", "top", "right", "bottom"] {
            let node = json!({"children": [
                {"position": "absolute", "inset": {side: held}},
            ]});
            assert_eq!(
                change(node),
                LayoutChange::BetweenHeldKeys {
                    first: 10,
                    last: 20
                },
                "{side}"
            );
        }
        let data = json!({"mode": "data", "data": "set", "channel": "x"});
        assert_eq!(
            change(json!({"flex_grow": data, "width": held})),
            LayoutChange::Anywhere
        );
        let same = json!({"mode": "keyframes", "keyframes": [
            {"time": 10, "value": "5px", "interpolation": {"type": "linear"}},
            {"time": 20, "value": "5px", "interpolation": {"type": "linear"}},
        ]});
        assert_eq!(
            change(json!({"width": same, "opacity": {"mode": "constant", "value": 0.5}})),
            LayoutChange::None
        );
    }
}
