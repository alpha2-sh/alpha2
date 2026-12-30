//! A content tree evaluated at one time, and the scene it draws.
//!
//! The rules follow After Effects and Lottie. Geometry accumulates in its group; a fill or stroke
//! paints all geometry listed before it, including nested groups', and a trim replaces that
//! geometry with its cut. Earlier paints draw on top, so a group is emitted from its last item
//! back to its first.
//!
//! Positions are normalized and lengths are fractions of the shorter side; [`build_scene`]
//! converts them to device pixels. Group transforms act in pixel space. A stroke is expanded in
//! its own group's space and then transformed, so a non-uniform scale makes the pen elliptical.

use crate::kept::{Entry, Painted, Recipe, Slots};
use crate::scene::{IRect, PaintKind, ScenePaint, SceneStop, VectorOp, VectorScene};
use crate::trim::{Measured, TrimSpan};
use crate::{
    CanvasSize, DashBudget, StrokeOutline, StrokeStyle, affine, project_far, shapes,
    stroke_outline, trim,
};
use alpha2_model::{FillRule, LineCap, LineJoin, Paint, PolystarKind, TrimMode};
use kurbo::{Affine, BezPath, Point, Vec2};
use std::sync::Arc;

/// A path vertex evaluated at one time, normalized.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct EvaluatedVertex {
    /// The vertex position.
    pub point: Point,
    /// The control point of the segment ending here, relative to `point`.
    pub in_tangent: Vec2,
    /// The control point of the segment starting here, relative to `point`.
    pub out_tangent: Vec2,
}

/// A subpath evaluated at one time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EvaluatedSubpath {
    /// Whether a segment joins the last vertex back to the first.
    pub closed: bool,
    /// The vertices.
    pub vertices: Vec<EvaluatedVertex>,
}

/// A path evaluated at one time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EvaluatedPath {
    /// The subpaths.
    pub subpaths: Vec<EvaluatedSubpath>,
}

impl From<&alpha2_model::Path> for EvaluatedPath {
    fn from(path: &alpha2_model::Path) -> Self {
        let point = |value: alpha2_model::Vec2| Point::new(f64::from(value.x), f64::from(value.y));
        let vector = |value: alpha2_model::Vec2| Vec2::new(f64::from(value.x), f64::from(value.y));
        Self {
            subpaths: path
                .subpaths
                .iter()
                .map(|subpath| EvaluatedSubpath {
                    closed: subpath.closed,
                    vertices: subpath
                        .vertices
                        .iter()
                        .map(|vertex| EvaluatedVertex {
                            point: point(vertex.point),
                            in_tangent: vector(vertex.in_tangent),
                            out_tangent: vector(vertex.out_tangent),
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

/// A geometry item evaluated at one time.
#[derive(Clone, Debug, PartialEq)]
pub enum EvaluatedGeometry {
    /// A rectangle.
    Rectangle {
        /// Centre.
        center: Point,
        /// Full size.
        size: Vec2,
        /// Corner radius, a fraction of the shorter side.
        corner_radius: f64,
        /// Clockwise rotation in degrees.
        rotation_degrees: f64,
    },
    /// An ellipse.
    Ellipse {
        /// Centre.
        center: Point,
        /// Full size.
        size: Vec2,
        /// Clockwise rotation in degrees.
        rotation_degrees: f64,
    },
    /// A star or polygon.
    Polystar {
        /// Star or polygon.
        kind: PolystarKind,
        /// Centre.
        center: Point,
        /// Number of points; the fractional part is dropped.
        points: f64,
        /// Points' radius, a fraction of the shorter side.
        outer_radius: f64,
        /// A star's inner radius, a fraction of the shorter side.
        inner_radius: f64,
        /// Roundness of the points.
        outer_roundness: f64,
        /// Roundness of a star's inner corners.
        inner_roundness: f64,
        /// Clockwise rotation in degrees.
        rotation_degrees: f64,
    },
    /// A Bezier path.
    Path(Arc<EvaluatedPath>),
}

impl EvaluatedGeometry {
    /// The geometry in the pixels of a picture of `size`.
    #[must_use]
    pub fn to_path(&self, size: CanvasSize) -> BezPath {
        let scale = size.scale();
        let pixel = |point: Point| Point::new(point.x * scale.x, point.y * scale.y);
        let extent = |vector: Vec2| Vec2::new(vector.x * scale.x, vector.y * scale.y);
        let unit = size.unit();
        match self {
            Self::Rectangle {
                center,
                size: extent_value,
                corner_radius,
                rotation_degrees,
            } => shapes::rectangle(
                pixel(*center),
                extent(*extent_value),
                corner_radius * unit,
                *rotation_degrees,
            ),
            Self::Ellipse {
                center,
                size: extent_value,
                rotation_degrees,
            } => shapes::ellipse(pixel(*center), extent(*extent_value), *rotation_degrees),
            Self::Polystar {
                kind,
                center,
                points,
                outer_radius,
                inner_radius,
                outer_roundness,
                inner_roundness,
                rotation_degrees,
            } => shapes::polystar(&shapes::Polystar {
                star: *kind == PolystarKind::Star,
                center: pixel(*center),
                points: *points,
                outer_radius: outer_radius * unit,
                inner_radius: inner_radius * unit,
                outer_roundness: *outer_roundness,
                inner_roundness: *inner_roundness,
                degrees: *rotation_degrees,
            }),
            Self::Path(path) => {
                let mut bez = BezPath::new();
                let mut vertices = Vec::new();
                for subpath in &path.subpaths {
                    vertices.clear();
                    vertices.extend(subpath.vertices.iter().map(|vertex| shapes::Vertex {
                        point: pixel(vertex.point),
                        in_tangent: extent(vertex.in_tangent),
                        out_tangent: extent(vertex.out_tangent),
                    }));
                    shapes::append_subpath(&mut bez, &vertices, subpath.closed);
                }
                bez
            }
        }
    }
}

/// A group's transform evaluated at one time, normalized.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct EvaluatedTransform {
    /// The point of the items placed at `position`.
    pub anchor: Point,
    /// Where `anchor` is placed.
    pub position: Point,
    /// Per-axis scale.
    pub scale: Vec2,
    /// Clockwise rotation in degrees.
    pub rotation_degrees: f64,
    /// Group opacity, in `0..=1`.
    pub opacity: f64,
}

impl Default for EvaluatedTransform {
    fn default() -> Self {
        Self {
            anchor: Point::ZERO,
            position: Point::ZERO,
            scale: Vec2::new(1.0, 1.0),
            rotation_degrees: 0.0,
            opacity: 1.0,
        }
    }
}

impl EvaluatedTransform {
    /// The transform in the pixels of a picture of `size`.
    #[must_use]
    pub fn affine(&self, size: CanvasSize) -> Affine {
        affine::placement(
            size.point(self.position.x, self.position.y),
            size.point(self.anchor.x, self.anchor.y),
            self.scale,
            self.rotation_degrees,
        )
    }
}

/// One content-tree item evaluated at one time.
#[derive(Clone, Debug, PartialEq)]
pub enum EvaluatedItem {
    /// Items drawn through one transform and opacity.
    Group {
        /// The items, front first. Shared so static subtrees are evaluated once.
        items: Arc<[EvaluatedItem]>,
        /// The group's transform.
        transform: EvaluatedTransform,
    },
    /// Geometry.
    Geometry(EvaluatedGeometry),
    /// A fill of the geometry before it.
    Fill {
        /// What covers it.
        paint: Paint,
        /// Opacity in `0..=1`.
        opacity: f64,
        /// Which regions are inside.
        rule: FillRule,
    },
    /// A stroke of the geometry before it.
    Stroke {
        /// What covers it.
        paint: Paint,
        /// Full width, a fraction of the shorter side.
        width: f64,
        /// Opacity in `0..=1`.
        opacity: f64,
        /// How segments meet.
        join: LineJoin,
        /// Miter limit.
        miter_limit: f64,
        /// How ends look.
        cap: LineCap,
        /// Dash and gap lengths as fractions of the shorter side; solid when empty.
        dash: Vec<f64>,
        /// Dash offset, a fraction of the shorter side.
        dash_offset: f64,
    },
    /// A trim of the geometry before it.
    Trim {
        /// Start fraction.
        start: f64,
        /// End fraction.
        end: f64,
        /// Offset in turns.
        offset: f64,
        /// Together or individually.
        mode: TrimMode,
    },
}

/// What [`item_paths`] reports of one item.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemPath {
    /// The item's place in the tree, like `items[0].items[2]`.
    pub at: String,
    /// What it covers in device pixels; empty for a group. Trims are not recorded.
    pub path: BezPath,
    /// How `path` is filled.
    pub rule: FillRule,
    /// Whether it is paint (a fill or a stroke) rather than geometry.
    pub paint: bool,
    /// The device pixels it reaches; a group's is its items'.
    pub bounds: kurbo::Rect,
}

struct Builder<'a> {
    size: CanvasSize,
    canvas: Option<CanvasSize>,
    /// Whether to format item names, which only queries read.
    named: bool,
    records: Option<Vec<ItemPath>>,
    dashes: &'a mut DashBudget,
    slots: Option<&'a mut Slots>,
    stop: &'a dyn Fn() -> bool,
}

/// The caller's stop function ended the build before the scene was whole.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the scene was stopped before it was whole")
    }
}

impl std::error::Error for Stopped {}

const NEVER: &dyn Fn() -> bool = &|| false;

/// A group's drawing in item order; the scene emits it back to front.
type Chunks = Vec<Vec<(VectorOp, String)>>;

/// The scene `items` draw on a picture of `size`.
#[must_use]
pub fn build_scene(items: &[EvaluatedItem], size: CanvasSize) -> VectorScene {
    build_scene_until(items, size, NEVER)
        .unwrap_or_else(|Stopped| VectorScene::new(Vec::new(), size.width, size.height))
}

/// [`build_scene`], asking `stop` before each item whether to end.
///
/// # Errors
/// [`Stopped`] once `stop` answers true.
pub fn build_scene_until(
    items: &[EvaluatedItem],
    size: CanvasSize,
    stop: &dyn Fn() -> bool,
) -> Result<VectorScene, Stopped> {
    let ops = build_scene_in(
        items,
        size,
        kurbo::Vec2::ZERO,
        Some(size),
        &mut DashBudget::default(),
        stop,
    )?;
    Ok(VectorScene::new(ops, size.width, size.height))
}

pub(crate) fn build_scene_keeping(
    items: &[EvaluatedItem],
    size: CanvasSize,
    slots: &mut Slots,
    dashes: &mut DashBudget,
    stop: &dyn Fn() -> bool,
) -> Result<VectorScene, Stopped> {
    let mut builder = Builder::new(size, false, false, dashes, stop);
    builder.slots = Some(slots);
    let (_, chunks) = builder.group(items, Affine::translate(kurbo::Vec2::ZERO), "")?;
    let ops = back_to_front(chunks).into_iter().map(|(op, _)| op);
    Ok(VectorScene::new(ops.collect(), size.width, size.height))
}

/// The operations `items` draw in a `space`-sized box placed at `origin` on `canvas`, like an
/// SVG viewBox. Positions and paints are normalized to `space`, and dashes come out of `dashes`,
/// which the boxes of one picture share. Output is clipped to `canvas`; without one it is whole,
/// for [`place_ops`]. [`build_scene_until`] is the case `space == canvas` at the origin.
///
/// # Errors
/// [`Stopped`] once `stop`, asked before each item, answers true.
pub fn build_scene_in(
    items: &[EvaluatedItem],
    space: CanvasSize,
    origin: kurbo::Vec2,
    canvas: Option<CanvasSize>,
    dashes: &mut DashBudget,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<VectorOp>, Stopped> {
    let mut builder = Builder::new(space, false, false, dashes, stop);
    builder.canvas = canvas;
    let (_, chunks) = builder.group(items, Affine::translate(origin), "")?;
    Ok(back_to_front(chunks)
        .into_iter()
        .map(|(op, _)| op)
        .collect())
}

/// `ops` with paths and paints mapped by `at` and clipped to `canvas`: what falls outside is left
/// out, and an identity `at` keeps every path as it is. A singular `at` leaves nothing.
#[must_use]
pub fn place_ops(ops: Vec<VectorOp>, at: Affine, canvas: CanvasSize) -> Vec<VectorOp> {
    if !affine::is_invertible(at) {
        return Vec::new();
    }
    let still = at == Affine::IDENTITY;
    let mut placed = Vec::with_capacity(ops.len());
    let mut layers = Vec::new();
    for op in ops {
        match op {
            VectorOp::PushLayer { opacity, .. } => {
                layers.push(placed.len());
                placed.push(VectorOp::PushLayer {
                    opacity,
                    bounds: IRect::default(),
                });
            }
            VectorOp::PopLayer => {
                let Some(start) = layers.pop() else {
                    continue;
                };
                let covered = fill_bounds(&placed[start..]);
                if covered.is_empty() {
                    placed.truncate(start);
                    continue;
                }
                if let VectorOp::PushLayer { bounds, .. } = &mut placed[start] {
                    *bounds = covered;
                }
                placed.push(VectorOp::PopLayer);
            }
            VectorOp::Fill {
                path,
                rule,
                mut paint,
                opacity,
                ..
            } => {
                let path = if still {
                    Arc::unwrap_or_clone(path).into_path()
                } else {
                    paint.inverse *= at.inverse();
                    at * &**path
                };
                let path = project_far(path, canvas.width, canvas.height);
                let bounds = IRect::covering(&path, canvas_rect(canvas));
                if !bounds.is_empty() {
                    placed.push(VectorOp::Fill {
                        path: Arc::new(path.into()),
                        rule,
                        paint,
                        opacity,
                        bounds,
                    });
                }
            }
        }
    }
    placed
}

fn fill_bounds(ops: &[VectorOp]) -> IRect {
    ops.iter()
        .filter_map(|op| match op {
            VectorOp::Fill { bounds, .. } => Some(*bounds),
            _ => None,
        })
        .fold(IRect::default(), IRect::union)
}

const WHOLE_PLANE: IRect = IRect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX);

fn canvas_rect(size: CanvasSize) -> IRect {
    IRect::new(
        0,
        0,
        i32::try_from(size.width).unwrap_or(i32::MAX),
        i32::try_from(size.height).unwrap_or(i32::MAX),
    )
}

/// The scene `items` draw, with each operation's item name (empty for layer push and pop).
#[must_use]
pub fn build_scene_with_items(
    items: &[EvaluatedItem],
    size: CanvasSize,
) -> (VectorScene, Vec<String>) {
    let mut dashes = DashBudget::default();
    let mut builder = Builder::new(size, true, false, &mut dashes, NEVER);
    let (_, chunks) = builder
        .group(items, Affine::IDENTITY, "items")
        .unwrap_or_default();
    let (ops, owners): (Vec<_>, Vec<_>) = back_to_front(chunks).into_iter().unzip();
    (VectorScene::new(ops, size.width, size.height), owners)
}

/// Every item's outline or painted area in document order, for queries.
#[must_use]
pub fn item_paths(items: &[EvaluatedItem], size: CanvasSize) -> Vec<ItemPath> {
    let mut dashes = DashBudget::default();
    let mut builder = Builder::new(size, true, true, &mut dashes, NEVER);
    match builder.group(items, Affine::IDENTITY, "items") {
        Ok(_) => builder.records.unwrap_or_default(),
        Err(Stopped) => Vec::new(),
    }
}

fn back_to_front(chunks: Chunks) -> Vec<(VectorOp, String)> {
    chunks.into_iter().rev().flatten().collect()
}

impl<'a> Builder<'a> {
    fn new(
        size: CanvasSize,
        named: bool,
        records: bool,
        dashes: &'a mut DashBudget,
        stop: &'a dyn Fn() -> bool,
    ) -> Self {
        Self {
            size,
            canvas: Some(size),
            named,
            records: records.then(Vec::new),
            dashes,
            slots: None,
            stop,
        }
    }

    fn painted(
        &mut self,
        entries: &[Entry],
        to_device: Affine,
        style: Option<&StrokeStyle>,
    ) -> Painted {
        let (size, canvas) = (self.size, self.canvas);
        let dashes = &mut *self.dashes;
        let recipe = self.slots.is_some().then(|| {
            Recipe::of_paint(
                entries,
                to_device,
                style.map(|style| (style, dashes.left())),
            )
        });
        let mut make = || {
            let (path, coverage) = match style {
                None => {
                    let mut device = BezPath::new();
                    for entry in entries {
                        let placed = to_device * entry.relative * entry.path(size);
                        device.extend(placed.elements().iter().copied());
                    }
                    (device, 1.0)
                }
                Some(style) => {
                    let mut local = BezPath::new();
                    for entry in entries {
                        let placed = entry.relative * entry.path(size);
                        local.extend(placed.elements().iter().copied());
                    }
                    let StrokeOutline { path, coverage } =
                        stroke_outline(&local, style, to_device, dashes);
                    (path, coverage)
                }
            };
            let path = match canvas {
                Some(canvas) => project_far(path, canvas.width, canvas.height),
                None => path,
            };
            Painted {
                bounds: IRect::covering(&path, canvas.map_or(WHOLE_PLANE, canvas_rect)),
                outline: Arc::new(path.into()),
                coverage,
                dashes_left: style
                    .is_some_and(|style| !style.dash.is_empty())
                    .then(|| dashes.left()),
            }
        };
        let painted = match (&mut self.slots, recipe) {
            (Some(slots), Some(recipe)) => slots.painted.kept_or_made(recipe, make),
            _ => make(),
        };
        if let Some(left) = painted.dashes_left {
            self.dashes.set_left(left);
        }
        painted
    }

    fn cut(
        &mut self,
        entries: &[Entry],
        to_device: Affine,
        span: TrimSpan,
        mode: TrimMode,
    ) -> Vec<Entry> {
        let make = || trim_entries(entries, self.size, to_device, span, mode);
        let cut = match &mut self.slots {
            Some(slots) => {
                let recipe = Recipe::of_cut(entries, to_device, span, mode);
                slots.cuts.kept_or_made(recipe, make)
            }
            None => make(),
        };
        cut.into_iter().map(Entry::of_cut).collect()
    }

    /// The pixel size of the space positions are normalized in.
    #[allow(clippy::cast_precision_loss)]
    fn space(&self) -> [f32; 2] {
        [self.size.width as f32, self.size.height as f32]
    }

    fn record(&mut self, at: &str, path: &BezPath, rule: FillRule, paint: bool) {
        if let Some(records) = &mut self.records {
            let bounds = if path.elements().is_empty() {
                kurbo::Rect::ZERO
            } else {
                kurbo::Shape::bounding_box(path)
            };
            records.push(ItemPath {
                at: at.to_owned(),
                path: path.clone(),
                rule,
                paint,
                bounds,
            });
        }
    }

    /// Reads a group's items, returning the geometry left for the enclosing group (in this
    /// group's space) and its drawing.
    #[allow(clippy::too_many_lines)]
    fn group(
        &mut self,
        items: &[EvaluatedItem],
        to_device: Affine,
        at: &str,
    ) -> Result<(Vec<Entry>, Chunks), Stopped> {
        let mut entries: Vec<Entry> = Vec::new();
        let mut chunks: Chunks = Vec::new();
        for (index, item) in items.iter().enumerate() {
            if (self.stop)() {
                return Err(Stopped);
            }
            let at = if self.named {
                format!("{at}[{index}]")
            } else {
                String::new()
            };
            match item {
                EvaluatedItem::Group { items, transform } => {
                    let local = transform.affine(self.size);
                    let record_index = self.records.as_ref().map(Vec::len);
                    let inner_at = if self.named {
                        format!("{at}.items")
                    } else {
                        String::new()
                    };
                    let (inner, drawing) = self.group(items, to_device * local, &inner_at)?;
                    if let (Some(records), Some(first)) = (&mut self.records, record_index) {
                        let bounds = records[first..]
                            .iter()
                            .map(|record| record.bounds)
                            .filter(|bounds| {
                                bounds.area() > 0.0 || bounds.width() > 0.0 || bounds.height() > 0.0
                            })
                            .reduce(|a, b| a.union(b))
                            .unwrap_or(kurbo::Rect::ZERO);
                        records.insert(
                            first,
                            ItemPath {
                                at: at.clone(),
                                path: BezPath::new(),
                                rule: FillRule::Nonzero,
                                paint: false,
                                bounds,
                            },
                        );
                    }
                    entries.extend(inner.into_iter().map(|entry| entry.within(local)));
                    let ops = back_to_front(drawing);
                    #[allow(clippy::cast_possible_truncation)]
                    let opacity = transform.opacity.clamp(0.0, 1.0) as f32;
                    if ops.is_empty() || opacity <= 0.0 {
                        continue;
                    }
                    if opacity < 1.0 {
                        let bounds = ops
                            .iter()
                            .filter_map(|(op, _)| match op {
                                VectorOp::Fill { bounds, .. } => Some(*bounds),
                                _ => None,
                            })
                            .fold(IRect::default(), IRect::union);
                        let mut layer = Vec::with_capacity(ops.len() + 2);
                        layer.push((VectorOp::PushLayer { opacity, bounds }, String::new()));
                        layer.extend(ops);
                        layer.push((VectorOp::PopLayer, String::new()));
                        chunks.push(layer);
                    } else {
                        chunks.push(ops);
                    }
                }
                EvaluatedItem::Geometry(geometry) => {
                    let entry = Entry::of_geometry(geometry);
                    if self.records.is_some() {
                        let device = to_device * entry.path(self.size);
                        self.record(&at, &device, FillRule::Nonzero, false);
                    }
                    entries.push(entry);
                }
                EvaluatedItem::Fill {
                    paint,
                    opacity,
                    rule,
                } => {
                    let painted = self.painted(&entries, to_device, None);
                    self.record(&at, &painted.outline, *rule, true);
                    if let Some(op) = self.fill_op(&painted, *rule, paint, *opacity, to_device) {
                        chunks.push(vec![(op, at)]);
                    }
                }
                EvaluatedItem::Stroke {
                    paint,
                    width,
                    opacity,
                    join,
                    miter_limit,
                    cap,
                    dash,
                    dash_offset,
                } => {
                    let unit = self.size.unit();
                    let style = StrokeStyle {
                        width: width * unit,
                        join: *join,
                        miter_limit: *miter_limit,
                        cap: *cap,
                        dash: dash.iter().map(|length| length.max(0.0) * unit).collect(),
                        dash_offset: dash_offset * unit,
                    };
                    let painted = self.painted(&entries, to_device, Some(&style));
                    self.record(&at, &painted.outline, FillRule::Nonzero, true);
                    let opacity = opacity.clamp(0.0, 1.0) * painted.coverage;
                    if let Some(op) =
                        self.fill_op(&painted, FillRule::Nonzero, paint, opacity, to_device)
                    {
                        chunks.push(vec![(op, at)]);
                    }
                }
                EvaluatedItem::Trim {
                    start,
                    end,
                    offset,
                    mode,
                } => {
                    let span = TrimSpan {
                        start: *start,
                        end: *end,
                        offset: *offset,
                    };
                    entries = self.cut(&entries, to_device, span, *mode);
                }
            }
        }
        Ok((entries, chunks))
    }

    fn fill_op(
        &self,
        painted: &Painted,
        rule: FillRule,
        paint: &Paint,
        opacity: f64,
        to_device: Affine,
    ) -> Option<VectorOp> {
        #[allow(clippy::cast_possible_truncation)]
        let opacity = opacity.clamp(0.0, 1.0) as f32;
        if opacity <= 0.0
            || painted.outline.elements().is_empty()
            || painted.bounds.is_empty()
            || !affine::is_invertible(to_device)
        {
            return None;
        }
        Some(VectorOp::Fill {
            path: Arc::clone(&painted.outline),
            rule,
            paint: scene_paint(paint, to_device.inverse(), self.space()),
            opacity,
            bounds: painted.bounds,
        })
    }
}

/// Trims `entries` measured in device pixels, keeping each entry's transform.
fn trim_entries(
    entries: &[Entry],
    size: CanvasSize,
    to_device: Affine,
    span: TrimSpan,
    mode: TrimMode,
) -> Vec<(Arc<BezPath>, Affine)> {
    // Every subpath, with the entry it came from.
    let mut owners = Vec::new();
    let mut parts = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        for subpath in trim::subpaths(entry.path(size)) {
            owners.push(index);
            parts.push(Measured {
                subpath,
                measure: to_device * entry.relative,
            });
        }
    }
    let kept = match mode {
        TrimMode::Together => trim::trim_together(&parts, span),
        TrimMode::Individually => trim::trim_individually(&parts, span),
    };
    let mut result: Vec<(BezPath, Affine)> = Vec::new();
    for (part, subpath) in kept {
        let relative = entries[owners[part]].relative;
        match result.last_mut() {
            Some((path, of)) if *of == relative => trim::append(path, &subpath),
            _ => {
                let mut path = BezPath::new();
                trim::append(&mut path, &subpath);
                result.push((path, relative));
            }
        }
    }
    result
        .into_iter()
        .map(|(path, relative)| (Arc::new(path), relative))
        .collect()
}

/// `paint` as a scene paint, mapped by `inverse` from device pixels into a `space`-sized paint
/// space.
#[must_use]
pub fn scene_paint(paint: &Paint, inverse: Affine, space: [f32; 2]) -> ScenePaint {
    let color = |value: alpha2_model::Rgba| [value.red, value.green, value.blue, value.alpha];
    let stops = |list: &[alpha2_model::GradientStop]| {
        list.iter()
            .map(|stop| SceneStop {
                offset: stop.offset,
                color: color(stop.color),
            })
            .collect::<Vec<_>>()
    };
    let spread = |value: alpha2_model::Spread| match value {
        alpha2_model::Spread::Pad => 0,
        alpha2_model::Spread::Repeat => 1,
        alpha2_model::Spread::Reflect => 2,
    };
    match paint {
        Paint::Solid { color: value } => ScenePaint {
            kind: PaintKind::Solid,
            a: [0.0; 2],
            b: [0.0; 2],
            spread: 0,
            stops: vec![SceneStop {
                offset: 0.0,
                color: color(*value),
            }],
            inverse,
            space,
        },
        Paint::LinearGradient {
            start,
            end,
            stops: list,
            spread: mode,
        } => ScenePaint {
            kind: PaintKind::Linear,
            a: [start.x, start.y],
            b: [end.x, end.y],
            spread: spread(*mode),
            stops: stops(list),
            inverse,
            space,
        },
        Paint::RadialGradient {
            center,
            radius,
            stops: list,
            spread: mode,
        } => ScenePaint {
            kind: PaintKind::Radial,
            a: [center.x, center.y],
            b: [*radius, 0.0],
            spread: spread(*mode),
            stops: stops(list),
            inverse,
            space,
        },
        Paint::ConicGradient {
            center,
            angle_degrees,
            stops: list,
        } => ScenePaint {
            kind: PaintKind::Conic,
            a: [center.x, center.y],
            b: [angle_degrees.to_radians(), 0.0],
            spread: 0,
            stops: stops(list),
            inverse,
            space,
        },
    }
}
