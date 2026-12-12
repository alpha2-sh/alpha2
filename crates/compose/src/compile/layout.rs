use std::collections::{BTreeMap, BTreeSet};

use alpha2_media::SourceId;
use alpha2_model::{
    Animated, AnimatedPoint, Clip, Composition, Generator, Keyframe, LayoutNode, LineClamp,
    MediaKind as ModelKind, MediaSource, NodeOp, Paint, Rgba, TrackKind, Vec2, VisualProperties,
};
use alpha2_text::TextRasterizer;
use alpha2_time::MediaTime;
use serde_json::json;

use crate::ComposeError;
use crate::lower::{
    AnimPrim, BoxContent, BoxPrim, BoxTree, Content, Coverage, CoveragePrim, GeometryPrim, Head,
    MaskShapePrim, Prim, StackPrim, Visual, align_point,
};

use super::assemble::issue_text;
use super::group::Graph;
use super::motion::{
    Opacity, Placement, Ramp, interpolation, map_animated, resolve_keys, windowed,
};
use super::visual::{reveal_animator, shape_items_placed};
use super::{Context, Hold, Lane, Lanes, Rect, Slot, constant, range};

impl Context<'_> {
    pub(super) fn layout_with_images(
        &mut self,
        root: &LayoutNode,
        inputs: &[crate::lower::LayoutInput],
        slot: &Slot,
        out: &mut Lanes,
        path: &str,
    ) -> Result<SourceId, ComposeError> {
        let (width, height) = self.canvas_px();
        let mut graph = Graph::default();
        let mut shown = BTreeMap::new();
        for input in inputs {
            let at = input.prim.head().path.clone();
            let node = if let Some((file, (picture_width, picture_height))) =
                &input.still_image_and_size
            {
                let source = self.media_source(file, ModelKind::Image, false);
                if let Some(record) = self.sources.iter_mut().find(|known| known.id == source) {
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
                let canvas = Slot {
                    start: 0,
                    len: slot.len,
                    rect: Rect {
                        x: 0.0,
                        y: 0.0,
                        width,
                        height,
                    },
                    hold: Hold::None,
                    ramp: None,
                    owners: slot.owners.clone(),
                    motions: Vec::new(),
                    pending: Vec::new(),
                    delay: 0,
                };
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
        self.compositions.push(composition);
        let source = self.source_id();
        let mut shown = MediaSource::new(source.clone(), "", ModelKind::Composition);
        shown.composition = Some(id);
        self.sources.push(shown);
        Ok(source)
    }

    /// Draws a box as layout segments in paint order, each placed child in its measured place
    /// between the segment under it and the one over it.
    pub(super) fn emit_box(
        &mut self,
        node: &BoxPrim,
        slot: &Slot,
        out: &mut Lanes,
    ) -> Result<(), ComposeError> {
        let path = node.head.path.clone();
        let rect = slot.rect.inset(node.inset);
        let (width, height) = self.canvas_px();
        let mut build = BoxBuild::default();
        let mut inner = self.box_json(&node.tree, slot.len, &mut build, &[0])?;
        inner["flex_grow"] = json!(1);
        // The layout picture is the canvas; the root's padding puts the box in `rect`.
        let root = json!({
            "padding": format!(
                "{}px {}px {}px {}px",
                rect.y,
                width - rect.x - rect.width,
                height - rect.y - rect.height,
                rect.x
            ),
            "children": [inner],
        });
        let mut root = root;
        normalize_layout(&mut root, slot.len, &path)?;
        let root: LayoutNode = serde_json::from_value(root).map_err(|error| {
            ComposeError::new(&path, format!("a box field is invalid: {error}"))
        })?;
        self.layout_fits(&root, &path, false)?;
        if build.places.is_empty() {
            self.box_clip(root, rect, slot, out);
            return Ok(());
        }
        if slot.motions.iter().any(Ramp::scales) {
            return Err(ComposeError::new(
                &path,
                "a box with pictures in it scales as one in a group",
            ));
        }
        let bounds = self.measure_box(&root, slot.len, &build, &path)?;
        let painted = preorder(&root)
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
                self.layout_fits(&layer, &path, true)?;
                self.box_clip(layer, rect, slot, out);
            }
            if let Some(place) = build.places.get(segment) {
                self.emit_place(place, &bounds, slot, out)?;
            }
        }
        Ok(())
    }

    /// Makes the project last `total`: when its content ends earlier, a transparent picture on a
    /// lane under everything lasts from that end to `total`.
    pub(super) fn fill_to(&mut self, lanes: &mut Lanes, total: i64) {
        let latest = lanes
            .visual
            .iter()
            .chain(&lanes.audio)
            .flat_map(|lane| {
                let raw = lane.raw.iter().flat_map(|track| &track.clips);
                let ends = raw.map(|clip| clip.timeline_range.end().ticks());
                lane.extent().map(|(_, end)| end).into_iter().chain(ends)
            })
            .max()
            .unwrap_or(0);
        if latest >= total {
            return;
        }
        self.here.push("spec.duration".to_owned());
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

    /// Refuses a box's layout tree the model would refuse, at the box's `path`; `segment` is a
    /// tree drawn between pictures, whose hidden leaves are isolated.
    fn layout_fits(
        &self,
        root: &LayoutNode,
        path: &str,
        segment: bool,
    ) -> Result<(), ComposeError> {
        let tree = Generator::Layout {
            root: Box::new(root.clone()),
        };
        tree.validate_on(self.width, self.height)
            .map_err(|issue| match issue {
                alpha2_model::GeneratorIssue::Layout(issue)
                    if segment && issue.problem == alpha2_model::LayoutProblem::TooManyIsolated =>
                {
                    ComposeError::new(
                        path,
                        format!(
                            "a box with a picture hides the leaves on the other side of it, and \
                         holds at most {} of them",
                            alpha2_model::MAX_LAYOUT_ISOLATED - 1
                        ),
                    )
                }
                issue => ComposeError::new(
                    path,
                    format!("its layout is invalid: {}", issue_text(&issue)),
                ),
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
            ramp: slot.ramp,
        };
        clip.visual.opacity = opacity.animation(clip.timeline_range);
        if !slot.motions.is_empty() {
            let (width, height) = self.canvas_px();
            let center = Vec2::new(
                (rect.x + rect.width / 2.0) / width,
                (rect.y + rect.height / 2.0) / height,
            );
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
        len: i64,
        build: &BoxBuild,
        path: &str,
    ) -> Result<Vec<alpha2_layout::NodeBounds>, ComposeError> {
        // Without fonts, a box without text is still measured; its text, if any, is refused.
        let empty;
        let measurer = if let Some(measurer) = &self.measurer {
            measurer
        } else {
            empty = TextRasterizer::empty();
            &empty
        };
        let size = alpha2_layout::PictureSize::new(self.width, self.height)
            .map_err(|_| ComposeError::new(path, "the canvas is too large for a layout"))?;
        let at = |ticks: i64| {
            alpha2_layout::measure_layout(
                measurer,
                root,
                MediaTime::from_ticks(ticks),
                size,
                (self.width, self.height),
            )
            .map(|bounds| bounds.nodes)
            .map_err(|error| {
                if self.measurer.is_none() {
                    ComposeError::new(
                        path,
                        "a box with text and pictures in it is measured with fonts; pass them",
                    )
                } else {
                    ComposeError::new(path, error.to_string())
                }
            })
        };
        let first = at(0)?;
        let last = at((len - 1).max(0))?;
        let nodes = preorder(root);
        for place in &build.places {
            for &index in place.ancestors.iter().chain([&place.index]) {
                let node = nodes[index];
                let drawn_as_laid = node.opacity.is_none()
                    && node.translate.is_none()
                    && node.scale.is_none()
                    && node.rotation_degrees.is_none();
                if first[index].border != last[index].border
                    || (index != place.index && !drawn_as_laid)
                {
                    return Err(ComposeError::new(
                        &place.path,
                        "a picture's place in a box keeps still: its size, position, and its \
                         boxes' opacity and transforms do not change",
                    ));
                }
            }
        }
        Ok(first)
    }

    /// A placed child, drawn in its measured border box and clipped to its rounded corners and
    /// to the boxes around it that hide their overflow.
    fn emit_place(
        &mut self,
        place: &Place,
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
        let mut shapes = Vec::new();
        if place.radius > 0.0 || !place.clips.is_empty() {
            shapes.push(MaskShapePrim {
                geometry: GeometryPrim::Rect {
                    center: AnimPrim::Value([0.5, 0.5]),
                    size: AnimPrim::Value([1.0, 1.0]),
                    corner: AnimPrim::Value(place.radius / shorter),
                    rotation: AnimPrim::Value(0.0),
                },
                mode: alpha2_model::MaskMode::Add,
                feather: AnimPrim::Value(0.0),
                invert: false,
            });
        }
        for (index, radius) in &place.clips {
            let clip = px(&bounds[*index].border);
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
                head: Head {
                    path: place.path.clone(),
                    at: place.prim.head().at,
                    duration: place.prim.head().duration,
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
            ..slot.clone()
        };
        self.emit_stack(&stack, &placed, out)
    }

    /// A box as layout JSON, numbering its nodes in paint order and noting placed children.
    fn box_json(
        &mut self,
        tree: &BoxTree,
        len: i64,
        build: &mut BoxBuild,
        ancestors: &[usize],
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
        let mut lineage = ancestors.to_vec();
        lineage.push(index);
        let hides = tree.css.get("overflow").and_then(serde_json::Value::as_str) == Some("hidden");
        let radius = self.layout_px(tree.css.get("border_radius"));
        let mut children = Vec::with_capacity(tree.children.len());
        for kid in &tree.children {
            let mut child = match &kid.content {
                BoxContent::Tree(inner) => self.box_json(inner, len, build, &lineage)?,
                BoxContent::Native(visual) => {
                    build.next();
                    self.native_json(visual, len)
                }
                BoxContent::Foreign(prim) => {
                    let place = build.next();
                    let mut placeholder = json!({});
                    if let Prim::Visual(visual) = prim
                        && let Some((w, h)) = self.picture_size(visual)
                        && !kid.item.contains_key("width")
                        && !kid.item.contains_key("height")
                        && !kid.item.contains_key("aspect_ratio")
                    {
                        #[allow(clippy::cast_precision_loss)]
                        let ratio = w as f32 / h.max(1) as f32;
                        placeholder["aspect_ratio"] = json!(ratio);
                    }
                    let mut clips = build.clips.clone();
                    if hides {
                        clips.push((index, radius));
                    }
                    build.places.push(Place {
                        index: place,
                        ancestors: lineage.clone(),
                        path: prim.head().path.clone(),
                        prim: prim.clone(),
                        radius: self.layout_px(kid.item.get("border_radius")),
                        clips,
                    });
                    placeholder
                }
            };
            if let Some(object) = child.as_object_mut() {
                object.extend(kid.item.clone());
            }
            children.push(child);
        }
        if hides {
            build.clips.push((index, radius));
        }
        node.insert("children".to_owned(), serde_json::Value::Array(children));
        if hides {
            build.clips.pop();
        }
        Ok(serde_json::Value::Object(node))
    }

    /// A layout size in canvas pixels: a number is a fraction of the canvas's shorter side.
    fn layout_px(&self, value: Option<&serde_json::Value>) -> f32 {
        #[allow(clippy::cast_possible_truncation)]
        match value {
            Some(serde_json::Value::Number(number)) => {
                number.as_f64().unwrap_or(0.0) as f32 * self.short_side()
            }
            Some(serde_json::Value::String(text)) => text
                .trim()
                .trim_end_matches("px")
                .trim()
                .parse::<f32>()
                .unwrap_or(0.0),
            _ => 0.0,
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
    fn native_json(&mut self, visual: &Visual, len: i64) -> serde_json::Value {
        let mut node = Self::leaf_json(visual, len);
        if let Some(object) = node.as_object_mut() {
            object.retain(|_, value| !value.is_null());
        }
        let start = visual.head.at.unwrap_or(0).clamp(0, len);
        let end = visual
            .head
            .duration
            .map_or(len, |duration| (start + duration).min(len));
        let mut timing = Slot {
            start,
            len: end - start,
            rect: self.canvas_rect(),
            hold: Hold::None,
            ramp: None,
            owners: BTreeSet::new(),
            motions: Vec::new(),
            pending: Vec::new(),
            delay: 0,
        };
        self.resolve_motion(&visual.head, &mut timing);
        let opacity = Opacity {
            base: visual.opacity,
            start,
            end,
            fade_in: visual.fade_in,
            fade_out: visual.fade_out,
            ramp: None,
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
        let travel = map_animated(
            position,
            |point: Vec2| json!({"x": format!("{}px", (point.x - 0.5) * width), "y": format!("{}px", (point.y - 0.5) * height)}),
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

/// Node numbers in paint order, placed children, and the enclosing boxes that hide their
/// overflow, collected while a box is built.
#[derive(Default)]
struct BoxBuild {
    count: usize,
    places: Vec<Place>,
    /// Boxes that hide their overflow, by number, with their corner radius in pixels.
    clips: Vec<(usize, f32)>,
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
    /// Its corner radius in pixels.
    radius: f32,
    /// The boxes around it that hide their overflow.
    clips: Vec<(usize, f32)>,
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
    let anim: crate::spec::Anim<serde_json::Value> = serde_json::from_value(value)
        .map_err(|error| ComposeError::new(path, error.to_string()))?;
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
            BoxContent::Foreign(prim) => vec![prim.clone()],
        })
        .collect()
}

fn to_json<T: serde::Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).expect("a model value serializes")
}
