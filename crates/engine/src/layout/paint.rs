//! A resolved layout's paint list in paint order. Vector fills are batched into as few scenes as
//! ordering allows, texts are textures placed 1:1 at whole pixels, isolated nodes are groups.

use super::unit_of;
use alpha2_eval::{EvaluatedImage, EvaluatedLayout, EvaluatedNode, NodeContent, ShapesPlan};
use alpha2_geometry::kurbo::{Affine, BezPath, Point, Rect, Shape, Vec2};
use alpha2_geometry::{
    CanvasSize, DashBudget, IRect, Stopped, VectorOp, VectorScene, build_scene_in, place_ops,
    scene_paint,
};
use alpha2_layout::{NodeRects, ResolvedLayout};
use alpha2_model::{FillRule, ObjectFit, Paint, Rgba};
use alpha2_render::{BlendMode, RenderSize};
use std::sync::Arc;

/// Pixel placement of an item: `anchor` lands on `position`, scaled per axis about it, then
/// rotated clockwise.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Placement {
    pub(crate) anchor: [f64; 2],
    pub(crate) position: [f64; 2],
    pub(crate) scale: [f64; 2],
    pub(crate) rotation_degrees: f64,
    pub(crate) opacity: f32,
    /// Whether this placement may rotate. Such groups never collapse, so the graph keeps its shape
    /// while the angle animates.
    pub(crate) rotates: bool,
}

impl Placement {
    pub(crate) const IDENTITY: Self = Self {
        anchor: [0.0; 2],
        position: [0.0; 2],
        scale: [1.0; 2],
        rotation_degrees: 0.0,
        opacity: 1.0,
        rotates: false,
    };

    #[expect(clippy::float_cmp, reason = "axes given the same scale")]
    fn is_uniform(self) -> bool {
        self.scale[0] == self.scale[1]
    }

    pub(crate) fn then(self, inner: Self) -> Self {
        debug_assert!(self.is_uniform() || inner.rotation_degrees == 0.0);
        let offset = [
            self.scale[0] * (inner.position[0] - self.anchor[0]),
            self.scale[1] * (inner.position[1] - self.anchor[1]),
        ];
        let (sine, cosine) = libm::sincos(self.rotation_degrees.to_radians());
        Self {
            anchor: inner.anchor,
            position: [
                self.position[0] + cosine * offset[0] - sine * offset[1],
                self.position[1] + sine * offset[0] + cosine * offset[1],
            ],
            scale: [
                self.scale[0] * inner.scale[0],
                self.scale[1] * inner.scale[1],
            ],
            rotation_degrees: self.rotation_degrees + inner.rotation_degrees,
            opacity: self.opacity * inner.opacity,
            rotates: self.rotates || inner.rotates,
        }
    }

    pub(crate) fn affine(self) -> Affine {
        let (sine, cosine) = libm::sincos(self.rotation_degrees.to_radians());
        let across = [cosine * self.scale[0], sine * self.scale[0]];
        let down = [-sine * self.scale[1], cosine * self.scale[1]];
        let corner = [0, 1].map(|axis| {
            self.position[axis] - (across[axis] * self.anchor[0] + down[axis] * self.anchor[1])
        });
        Affine::new([across[0], across[1], down[0], down[1], corner[0], corner[1]])
    }
}

/// One entry of a layout's paint list.
#[derive(Clone, Debug)]
pub(crate) enum PaintItem {
    /// Vector fills drawn together over the picture.
    Vector {
        scene: Arc<VectorScene>,
        place: Placement,
    },
    /// The text with this index, its texture origin at `place`.
    Text {
        index: usize,
        place: Placement,
        layered: bool,
    },
    Image {
        input: String,
        rect: [f64; 4],
        share: [f64; 2],
        place: Placement,
        clip: IRect,
    },
    /// An isolated node: `items` composited, clipped to `clip`, placed by `place`, blended by
    /// `blend_mode`.
    Group {
        items: Vec<PaintItem>,
        clip: Option<Arc<VectorScene>>,
        place: Placement,
        blend_mode: BlendMode,
    },
}

/// A text node's texture as the paint list sees it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct TextBox {
    /// Where its layout box's top-left corner lies in its texture.
    pub(crate) corner: [u32; 2],
    pub(crate) size: [u32; 2],
    pub(crate) shadow_reach: [u32; 4],
}

enum Building {
    Vector {
        ops: Vec<VectorOp>,
        bounds: IRect,
        reach: Rect,
    },
    Text {
        index: usize,
        origin: [i32; 2],
        size: [u32; 2],
        bounds: IRect,
        layered: bool,
    },
    Image {
        input: String,
        rect: [f64; 4],
        share: [f64; 2],
        clip: IRect,
    },
    Group {
        items: Vec<Building>,
        clip: Option<Vec<VectorOp>>,
        place: Option<Placement>,
        blend_mode: BlendMode,
    },
}

struct Builder<'a> {
    unit: f64,
    rects: &'a [NodeRects],
    texts: &'a [Option<TextBox>],
    /// The next node's index in preorder, and the next text node's.
    node: usize,
    text: usize,
    time: alpha2_time::MediaTime,
    dashes: DashBudget,
    stop: &'a dyn Fn() -> bool,
}

/// The paint list of `layout` on a picture of `size`. `texts` gives each text node's texture in
/// preorder (`None` for empty text).
pub(crate) fn paint_list(
    layout: &EvaluatedLayout,
    resolved: &ResolvedLayout,
    size: RenderSize,
    texts: &[Option<TextBox>],
    stop: &dyn Fn() -> bool,
) -> Result<Vec<PaintItem>, Stopped> {
    let mut builder = Builder {
        unit: f64::from(unit_of(size)),
        rects: &resolved.nodes,
        texts,
        node: 0,
        text: 0,
        time: layout.time,
        dashes: DashBudget::default(),
        stop,
    };
    let mut items = Vec::new();
    builder.node(&layout.root, &mut items)?;
    let picture = Picture {
        canvas: size,
        view: View::Window(Placement::IDENTITY),
    };
    Ok(items
        .into_iter()
        .filter_map(|item| picture.finish(item))
        .collect())
}

impl Builder<'_> {
    fn node(&mut self, node: &EvaluatedNode, out: &mut Vec<Building>) -> Result<(), Stopped> {
        let Some(&rects) = self.rects.get(self.node) else {
            return Ok(());
        };
        self.node += 1;
        let border = rects.border;
        let radius = f64::from(node.paint.border_radius) * self.unit;
        let placed = node.visual.map(|visual| {
            let center = [
                f64::from(border[0] + border[2]) * 0.5,
                f64::from(border[1] + border[3]) * 0.5,
            ];
            Placement {
                anchor: center,
                position: [
                    center[0] + f64::from(visual.translate.x) * self.unit,
                    center[1] + f64::from(visual.translate.y) * self.unit,
                ],
                scale: [f64::from(visual.scale.x), f64::from(visual.scale.y)],
                rotation_degrees: f64::from(visual.rotation_degrees),
                opacity: visual.opacity,
                // Presence, not the angle, decides, so the graph keeps its shape.
                rotates: true,
            }
        });
        let blend_mode = node.blend_mode.map(crate::frame::blend_mode);
        let clip_path = node
            .clip_path
            .as_ref()
            .map(|plan| self.clip_path(plan, rects.padding))
            .transpose()?;
        let grouped = placed.is_some() || blend_mode.is_some() || clip_path.is_some();
        let mut own = Vec::new();
        let target = if grouped { &mut own } else { &mut *out };
        if let Some(paint) = &node.paint.background {
            let path = rounded(border, radius);
            fill(target, path, FillRule::Nonzero, paint, border);
        }
        // The padding box, rounded by the radius left inside the border.
        let inner_radius = (radius - f64::from(rects.padding[0] - border[0])).max(0.0);
        if let Some((width, paint)) = &node.paint.border
            && *width > 0.0
        {
            let mut path = rounded(border, radius);
            path.extend(rounded(rects.padding, inner_radius));
            fill(target, path, FillRule::Evenodd, paint, border);
        }
        let clip = node
            .clip
            .then(|| white_fill(rounded(rects.padding, inner_radius), rects.padding));
        let mut content = Vec::new();
        let content_target = if clip.is_some() {
            &mut content
        } else {
            &mut *target
        };
        self.content(node, rects, content_target)?;
        if let Some(clip) = clip {
            target.push(Building::Group {
                items: content,
                clip: Some(clip),
                place: None,
                blend_mode: BlendMode::Normal,
            });
        }
        if grouped {
            out.push(Building::Group {
                items: own,
                clip: clip_path,
                place: placed,
                blend_mode: blend_mode.unwrap_or_default(),
            });
        }
        Ok(())
    }

    fn content(
        &mut self,
        node: &EvaluatedNode,
        rects: NodeRects,
        out: &mut Vec<Building>,
    ) -> Result<(), Stopped> {
        match &node.content {
            NodeContent::Empty => {}
            NodeContent::Children(children) => {
                for child in children {
                    self.node(child, out)?;
                }
            }
            NodeContent::Text(content) => {
                let index = self.text;
                self.text += 1;
                if let Some(Some(text)) = self.texts.get(index) {
                    #[allow(clippy::cast_possible_truncation)]
                    let corner = [rects.content[0] as i32, rects.content[1] as i32];
                    let origin = [
                        corner[0].saturating_sub_unsigned(text.corner[0]),
                        corner[1].saturating_sub_unsigned(text.corner[1]),
                    ];
                    let bounds = IRect::new(
                        origin[0].saturating_sub_unsigned(text.shadow_reach[0]),
                        origin[1].saturating_sub_unsigned(text.shadow_reach[1]),
                        origin[0].saturating_add_unsigned(
                            text.size[0].saturating_add(text.shadow_reach[2]),
                        ),
                        origin[1].saturating_add_unsigned(
                            text.size[1].saturating_add(text.shadow_reach[3]),
                        ),
                    );
                    out.push(Building::Text {
                        index,
                        origin,
                        size: text.size,
                        bounds,
                        layered: content.casts_shadows(),
                    });
                }
            }
            NodeContent::Shape(plan) => {
                let [left, top, right, bottom] = rects.content;
                let (width, height) = (right - left, bottom - top);
                if width < 1.0 || height < 1.0 {
                    return Ok(());
                }
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let space = CanvasSize::new(width as u32, height as u32);
                let items = plan.evaluate(self.time, f64::from(width) / f64::from(height));
                let ops = build_scene_in(
                    &items,
                    space,
                    Vec2::new(f64::from(left), f64::from(top)),
                    None,
                    &mut self.dashes,
                    self.stop,
                )?;
                let bounds = ops
                    .iter()
                    .filter_map(|op| match op {
                        VectorOp::Fill { bounds, .. } => Some(*bounds),
                        _ => None,
                    })
                    .fold(IRect::default(), IRect::union);
                add_vector(out, ops, bounds);
            }
            NodeContent::Image(image) => {
                if let Some(item) = image_item(image, rects.content, self.unit) {
                    out.push(item);
                }
            }
        }
        Ok(())
    }

    fn clip_path(
        &mut self,
        plan: &ShapesPlan,
        padding: [f32; 4],
    ) -> Result<Vec<VectorOp>, Stopped> {
        let [left, top, right, bottom] = padding;
        let (width, height) = (right - left, bottom - top);
        if width < 1.0 || height < 1.0 {
            return Ok(Vec::new());
        }
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a layout's size in pixels"
        )]
        let space = CanvasSize::new(width as u32, height as u32);
        let items = plan.evaluate(self.time, f64::from(width) / f64::from(height));
        build_scene_in(
            &items,
            space,
            Vec2::new(f64::from(left), f64::from(top)),
            None,
            &mut self.dashes,
            self.stop,
        )
    }
}

fn fill(out: &mut Vec<Building>, path: BezPath, rule: FillRule, paint: &Paint, space: [f32; 4]) {
    if let Some(op) = fill_op(path, rule, paint, space) {
        let VectorOp::Fill { bounds, .. } = op else {
            return;
        };
        add_vector(out, vec![op], bounds);
    }
}

fn image_item(image: &EvaluatedImage, content: [f32; 4], unit: f64) -> Option<Building> {
    let [left, top, right, bottom] = content.map(f64::from);
    let space = [right - left, bottom - top];
    let natural = [
        f64::from(image.size.x) * unit,
        f64::from(image.size.y) * unit,
    ];
    let [width, height] = fitted_size(image.fit, natural, space);
    if !(width > 0.0 && height > 0.0 && space[0] > 0.0 && space[1] > 0.0) {
        return None;
    }
    let x = left + (space[0] - width) * f64::from(image.position.x);
    let y = top + (space[1] - height) * f64::from(image.position.y);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "pixel edges of the content box"
    )]
    let clip = IRect::new(left as i32, top as i32, right as i32, bottom as i32);
    Some(Building::Image {
        input: image.input.clone(),
        rect: [x, y, x + width, y + height],
        share: [f64::from(image.share.x), f64::from(image.share.y)],
        clip,
    })
}

fn fitted_size(fit: ObjectFit, natural: [f64; 2], space: [f64; 2]) -> [f64; 2] {
    if !(natural[0] > 0.0 && natural[1] > 0.0) {
        return [0.0; 2];
    }
    let contain = (space[0] / natural[0]).min(space[1] / natural[1]);
    let scale = match fit {
        ObjectFit::Fill => return space,
        ObjectFit::Contain => contain,
        ObjectFit::Cover => (space[0] / natural[0]).max(space[1] / natural[1]),
        ObjectFit::None => 1.0,
        ObjectFit::ScaleDown => contain.min(1.0),
    };
    natural.map(|side| side * scale)
}

const WHOLE_PLANE: IRect = IRect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX);

/// A fill op of `path`, its paint normalized to `space`; `None` when it covers nothing.
fn fill_op(path: BezPath, rule: FillRule, paint: &Paint, space: [f32; 4]) -> Option<VectorOp> {
    let bounds = IRect::covering(&path, WHOLE_PLANE);
    let (width, height) = (space[2] - space[0], space[3] - space[1]);
    if bounds.is_empty() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let inverse = Affine::translate((-f64::from(space[0]), -f64::from(space[1])));
    Some(VectorOp::Fill {
        path: Arc::new(path.into()),
        rule,
        paint: scene_paint(paint, inverse, [width, height]),
        opacity: 1.0,
        bounds,
    })
}

fn white_fill(path: BezPath, space: [f32; 4]) -> Vec<VectorOp> {
    let white = Paint::Solid {
        color: Rgba::new(1.0, 1.0, 1.0, 1.0),
    };
    fill_op(path, FillRule::Nonzero, &white, space)
        .into_iter()
        .collect()
}

/// Rounded rectangle `[left, top, right, bottom]`, radius capped at half its shorter side.
fn rounded(rect: [f32; 4], radius: f64) -> BezPath {
    let [left, top, right, bottom] = rect.map(f64::from);
    alpha2_geometry::shapes::rectangle(
        Point::new(f64::midpoint(left, right), f64::midpoint(top, bottom)),
        Vec2::new(right - left, bottom - top),
        radius,
        0.0,
    )
}

/// Adds vector ops to the last vector batch when nothing drawn since overlaps `bounds`, else
/// starts a new batch. Compositing is associative, so the picture matches up to rounding.
fn add_vector(out: &mut Vec<Building>, ops: Vec<VectorOp>, bounds: IRect) {
    if ops.is_empty() {
        return;
    }
    let reach = path_reach(&ops);
    for item in out.iter_mut().rev() {
        match item {
            Building::Vector {
                ops: batch,
                bounds: covered,
                reach: reached,
            } => {
                batch.extend(ops);
                *covered = covered.union(bounds);
                *reached = reached.union(reach);
                return;
            }
            Building::Text { bounds: text, .. } if text.intersect(bounds).is_empty() => {}
            Building::Text { .. } | Building::Image { .. } | Building::Group { .. } => break,
        }
    }
    out.push(Building::Vector { ops, bounds, reach });
}

fn path_reach(ops: &[VectorOp]) -> Rect {
    let united = ops
        .iter()
        .filter_map(|op| match op {
            VectorOp::Fill { path, .. } => Some(path.bounding_box()),
            _ => None,
        })
        .reduce(|union, path| union.union(path));
    united.unwrap_or(Rect::ZERO)
}

#[expect(clippy::cast_precision_loss, reason = "pixel edges of a content box")]
fn upright_fill(rect: IRect) -> Vec<VectorOp> {
    let edges = [rect.x0, rect.y0, rect.x1, rect.y1].map(|edge| edge as f32);
    white_fill(rounded(edges, 0.0), edges)
}

fn pixel_rect(rect: IRect) -> Rect {
    let [x0, y0, x1, y1] = [rect.x0, rect.y0, rect.x1, rect.y1].map(f64::from);
    Rect::new(x0, y0, x1, y1)
}

fn mapped(at: Affine, rect: Rect) -> Rect {
    if rect.is_zero_area() {
        Rect::ZERO
    } else {
        at.transform_rect_bbox(rect)
    }
}

fn joined(rects: impl Iterator<Item = Rect>) -> Rect {
    rects
        .filter(|rect| !rect.is_zero_area())
        .reduce(|union, rect| union.union(rect))
        .unwrap_or(Rect::ZERO)
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Reach {
    Drawn,
    WithoutShadowsAndPlacements,
}

impl Building {
    fn reach(&self, kind: Reach) -> Rect {
        match self {
            Self::Vector { reach, .. } => *reach,
            Self::Text {
                origin,
                size,
                bounds,
                ..
            } => match kind {
                Reach::Drawn => pixel_rect(*bounds),
                Reach::WithoutShadowsAndPlacements => {
                    let [x, y] = origin.map(f64::from);
                    let [width, height] = size.map(f64::from);
                    Rect::new(x, y, x + width, y + height)
                }
            },
            Self::Image { clip, .. } => pixel_rect(*clip),
            Self::Group {
                items, clip, place, ..
            } => {
                let content = content_reach(items, clip.as_deref(), kind);
                match place {
                    Some(place) if kind == Reach::Drawn => mapped(place.affine(), content),
                    _ => content,
                }
            }
        }
    }

    fn turns(&self) -> bool {
        match self {
            Self::Group { items, place, .. } => {
                place.is_some_and(|place| place.rotation_degrees != 0.0)
                    || items.iter().any(Self::turns)
            }
            _ => false,
        }
    }
}

fn content_reach(items: &[Building], clip: Option<&[VectorOp]>, kind: Reach) -> Rect {
    let content = joined(items.iter().map(|item| item.reach(kind)));
    clip.map_or(content, |clip| {
        let kept = content.intersect(path_reach(clip));
        if kept.is_zero_area() {
            Rect::ZERO
        } else {
            kept
        }
    })
}

#[derive(Copy, Clone)]
enum View {
    Window(Placement),
    InPlace(Placement),
}

impl View {
    fn place(self) -> Placement {
        match self {
            Self::Window(place) | Self::InPlace(place) => place,
        }
    }
}

fn window(corner: [f64; 2], scale: f64) -> Placement {
    Placement {
        anchor: corner,
        scale: [scale; 2],
        ..Placement::IDENTITY
    }
}

fn seen_through(place: Placement, window: Placement) -> Placement {
    let shrunk = window.scale[0];
    Placement {
        anchor: [0, 1].map(|axis| shrunk * (place.anchor[axis] - window.anchor[axis])),
        scale: place.scale.map(|scale| scale / shrunk),
        ..place
    }
}

const WINDOW_SAMPLING_MARGIN: f64 = 2.0;

const ANTIALIASED_EDGE_REACH: f64 = 1.0 / 16.0;

#[derive(Copy, Clone)]
struct Picture {
    canvas: RenderSize,
    view: View,
}

impl Picture {
    fn seen(self, view: View) -> Self {
        Self { view, ..self }
    }

    fn size(self) -> [f64; 2] {
        [self.canvas.width, self.canvas.height].map(f64::from)
    }

    fn holds(self, rect: Rect) -> bool {
        let [width, height] = self.size();
        rect.x0 >= -ANTIALIASED_EDGE_REACH
            && rect.y0 >= -ANTIALIASED_EDGE_REACH
            && rect.x1 <= width + ANTIALIASED_EDGE_REACH
            && rect.y1 <= height + ANTIALIASED_EDGE_REACH
    }

    fn has_room_for(self, rect: Rect) -> bool {
        let [width, height] = self.size();
        let sides = rect.expand();
        sides.width() + 2.0 * WINDOW_SAMPLING_MARGIN <= width
            && sides.height() + 2.0 * WINDOW_SAMPLING_MARGIN <= height
    }

    fn window_on(self, rect: Rect) -> Placement {
        let corner = |low: f64, high: f64, side: f64| {
            if low >= -ANTIALIASED_EDGE_REACH && high <= side + ANTIALIASED_EDGE_REACH {
                0.0
            } else {
                low.floor() - WINDOW_SAMPLING_MARGIN
            }
        };
        let [width, height] = self.size();
        window(
            [
                corner(rect.x0, rect.x1, width),
                corner(rect.y0, rect.y1, height),
            ],
            1.0,
        )
    }

    fn shown(self, drawn: Rect, place: Placement) -> Rect {
        let at = place.affine();
        if !alpha2_geometry::affine::is_invertible(at) {
            return Rect::ZERO;
        }
        let [width, height] = self.size();
        let smallest = place.scale[0].abs().min(place.scale[1].abs());
        let margin = WINDOW_SAMPLING_MARGIN + (1.0 / smallest).ceil();
        let canvas = Rect::new(0.0, 0.0, width, height);
        let visible = at.inverse().transform_rect_bbox(canvas);
        let shown = visible.inflate(margin, margin).intersect(drawn);
        if shown.is_zero_area() {
            Rect::ZERO
        } else {
            shown
        }
    }

    fn view_of(
        self,
        items: &[Building],
        clip: Option<&[VectorOp]>,
        place: Placement,
        blend_mode: BlendMode,
    ) -> View {
        if let ([Building::Text { layered: false, .. }], None, BlendMode::Normal) =
            (items, clip, blend_mode)
        {
            return View::Window(Placement::IDENTITY);
        }
        let laid_out = content_reach(items, clip, Reach::WithoutShadowsAndPlacements);
        let drawn = content_reach(items, clip, Reach::Drawn);
        let fits = self.holds(laid_out) || self.has_room_for(laid_out);
        if fits && let Some(window) = self.window_for(drawn, place) {
            return View::Window(window);
        }
        if place.is_uniform() || !items.iter().any(Building::turns) {
            return View::InPlace(Placement {
                opacity: 1.0,
                ..place
            });
        }
        View::Window(
            self.window_for(drawn, place)
                .unwrap_or_else(|| self.shrunk_window(drawn, place)),
        )
    }

    fn window_for(self, drawn: Rect, place: Placement) -> Option<Placement> {
        if self.holds(drawn) || self.has_room_for(drawn) {
            return Some(self.window_on(drawn));
        }
        let shown = self.shown(drawn, place);
        (self.holds(shown) || self.has_room_for(shown)).then(|| self.window_on(shown))
    }

    fn shrunk_window(self, drawn: Rect, place: Placement) -> Placement {
        let shown = self
            .shown(drawn, place)
            .inflate(WINDOW_SAMPLING_MARGIN, WINDOW_SAMPLING_MARGIN);
        let [width, height] = self.size();
        let scale = (width / shown.width())
            .min(height / shown.height())
            .min(1.0);
        window([shown.x0, shown.y0], scale)
    }

    fn scene(self, ops: Vec<VectorOp>) -> Arc<VectorScene> {
        let RenderSize { width, height } = self.canvas;
        let canvas = CanvasSize::new(width, height);
        let ops = place_ops(ops, self.view.place().affine(), canvas);
        Arc::new(VectorScene::new(ops, width, height))
    }

    fn finish(self, item: Building) -> Option<PaintItem> {
        Some(match item {
            Building::Vector { ops, .. } => PaintItem::Vector {
                scene: self.scene(ops),
                place: Placement::IDENTITY,
            },
            Building::Text {
                index,
                origin,
                layered,
                ..
            } => {
                let text = PaintItem::Text {
                    index,
                    layered,
                    place: self.view.place().then(Placement {
                        position: origin.map(f64::from),
                        ..Placement::IDENTITY
                    }),
                };
                match self.view {
                    View::InPlace(place) if layered => {
                        return self.shadowed_text(item, text, place);
                    }
                    _ => text,
                }
            }
            Building::Image {
                input,
                rect,
                share,
                clip,
            } => {
                let place = self.view.place();
                let image = |clip| PaintItem::Image {
                    input,
                    rect,
                    share,
                    place,
                    clip,
                };
                match self.view {
                    View::Window(_) => {
                        let clip = place.affine().transform_rect_bbox(pixel_rect(clip));
                        image(super::draw::outward([clip.x0, clip.y0, clip.x1, clip.y1]))
                    }
                    View::InPlace(_) => PaintItem::Group {
                        items: vec![image(super::draw::canvas_rect(self.canvas))],
                        clip: Some(self.scene(upright_fill(clip))),
                        place: Placement::IDENTITY,
                        blend_mode: BlendMode::Normal,
                    },
                }
            }
            Building::Group {
                items,
                clip,
                place,
                blend_mode,
            } => return self.group(items, clip, place, blend_mode),
        })
    }

    fn shadowed_text(
        self,
        text: Building,
        placed: PaintItem,
        place: Placement,
    ) -> Option<PaintItem> {
        let drawn = text.reach(Reach::Drawn);
        let window = self.window_for(drawn, place);
        let upright = place.is_uniform() && place.scale[0] > 0.0 && place.rotation_degrees == 0.0;
        let (item, place) = match window {
            None if upright => (placed, Placement::IDENTITY),
            _ => {
                let window = window.unwrap_or_else(|| self.shrunk_window(drawn, place));
                (
                    self.seen(View::Window(window)).finish(text)?,
                    seen_through(place, window),
                )
            }
        };
        Some(PaintItem::Group {
            items: vec![item],
            clip: None,
            place,
            blend_mode: BlendMode::Normal,
        })
    }

    fn group(
        self,
        items: Vec<Building>,
        clip: Option<Vec<VectorOp>>,
        own: Option<Placement>,
        blend_mode: BlendMode,
    ) -> Option<PaintItem> {
        let (picture, place) = match own {
            None => (self, Placement::IDENTITY),
            Some(own) => {
                let whole = self.view.place().then(own);
                let view = self.view_of(&items, clip.as_deref(), whole, blend_mode);
                let place = match view {
                    View::Window(window) => seen_through(whole, window),
                    View::InPlace(_) => Placement {
                        opacity: whole.opacity,
                        rotates: whole.rotates,
                        ..Placement::IDENTITY
                    },
                };
                (self.seen(view), place)
            }
        };
        let mut items = items
            .into_iter()
            .filter_map(|item| picture.finish(item))
            .collect::<Vec<_>>();
        if items.is_empty() {
            return None;
        }
        if clip.is_none() && blend_mode == BlendMode::Normal && items.len() == 1 {
            match items.pop() {
                Some(PaintItem::Vector {
                    scene,
                    place: inner,
                }) if !inner.rotates => {
                    return Some(PaintItem::Vector {
                        scene,
                        place: place.then(inner),
                    });
                }
                Some(PaintItem::Text {
                    index,
                    place: inner,
                    layered: false,
                }) if !inner.rotates => {
                    return Some(PaintItem::Text {
                        index,
                        layered: false,
                        place: place.then(inner),
                    });
                }
                Some(other) => items.push(other),
                None => {}
            }
        }
        Some(PaintItem::Group {
            items,
            clip: clip.map(|clip| picture.scene(clip)),
            place,
            blend_mode,
        })
    }
}
