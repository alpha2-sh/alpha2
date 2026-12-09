//! Bleeding text boxes, drawn as a vector picture under the text's raster.

use alpha2_geometry::kurbo::{Affine, BezPath, Point};
use alpha2_geometry::shapes::KAPPA;
use alpha2_geometry::{
    IRect, PaintKind, ScenePaint, SceneStop, StrokeStyle, VectorOp, VectorScene, stroke_outline,
};
use alpha2_model::{FillRule, LineCap, LineJoin};
use alpha2_render::{LayerTransform, RenderSize};
use alpha2_text::{TextBackground, TextGradientKind, TextSpread};
use std::sync::Arc;

/// A text's bleeding boxes ([`alpha2_text::TextRasterResult::bleed`]) and their look.
#[derive(Debug)]
pub struct TextBleed {
    pub(crate) boxes: Vec<[f32; 4]>,
    pub(crate) look: TextBackground,
}

impl TextBleed {
    /// The bleeding boxes `raster` left out for `request`, if any.
    pub(crate) fn of(
        request: &alpha2_text::TextRasterRequest,
        raster: &alpha2_text::TextRasterResult,
    ) -> Option<Arc<Self>> {
        let look = request.background.clone()?;
        (!raster.bleed.is_empty()).then(|| {
            Arc::new(Self {
                boxes: raster.bleed.clone(),
                look,
            })
        })
    }

    /// The boxes of a text whose `width` by `height` raster is placed by `visual` on a picture of
    /// `size`, each bleeding edge run on past the picture's edge by its radius and border, so
    /// neither shows there; a gradient spans the part of the box on the picture.
    pub(crate) fn scene(
        &self,
        visual: LayerTransform,
        [width, height]: [u32; 2],
        size: RenderSize,
    ) -> VectorScene {
        let (frame_width, frame_height) = (f64::from(size.width), f64::from(size.height));
        let to_picture = Affine::translate((
            f64::from(visual.position[0]) * frame_width,
            f64::from(visual.position[1]) * frame_height,
        )) * Affine::rotate(f64::from(visual.rotation_degrees).to_radians())
            * Affine::scale_non_uniform(
                f64::from(visual.scale[0]) * frame_width / f64::from(width.max(1)),
                f64::from(visual.scale[1]) * frame_height / f64::from(height.max(1)),
            )
            * Affine::translate((
                -f64::from(visual.anchor[0]) * f64::from(width),
                -f64::from(visual.anchor[1]) * f64::from(height),
            ));
        let mut ops = Vec::new();
        if to_picture.determinant().abs() > 1e-12 {
            let to_text = to_picture.inverse();
            let corners = [
                (0.0, 0.0),
                (frame_width, 0.0),
                (0.0, frame_height),
                (frame_width, frame_height),
            ]
            .map(|corner| to_text * Point::from(corner));
            let frame = [
                corners.iter().map(|point| point.x).fold(f64::MAX, f64::min),
                corners.iter().map(|point| point.y).fold(f64::MAX, f64::min),
                corners.iter().map(|point| point.x).fold(f64::MIN, f64::max),
                corners.iter().map(|point| point.y).fold(f64::MIN, f64::max),
            ];
            let canvas = IRect::new(
                0,
                0,
                i32::try_from(size.width).unwrap_or(i32::MAX),
                i32::try_from(size.height).unwrap_or(i32::MAX),
            );
            for shape in &self.boxes {
                self.draw(&mut ops, shape.map(f64::from), frame, to_picture, canvas);
            }
        }
        VectorScene::new(ops, size.width, size.height)
    }

    fn draw(
        &self,
        ops: &mut Vec<VectorOp>,
        shape: [f64; 4],
        frame: [f64; 4],
        to_picture: Affine,
        canvas: IRect,
    ) {
        let [top, right, bottom, left] = self.look.bleed;
        let edges = [left, top, right, bottom];
        let shown: [f64; 4] = std::array::from_fn(|side| {
            if edges[side] {
                frame[side]
            } else {
                shape[side]
            }
        });
        let (across, down) = (shown[2] - shown[0], shown[3] - shown[1]);
        if across <= 0.0 || down <= 0.0 {
            return;
        }
        let radius = f64::from(self.look.radius)
            .min(across.min(down) * 0.5)
            .max(0.0);
        let border = self
            .look
            .border
            .as_ref()
            .map_or(0.0, |border| f64::from(border.width));
        let past = radius + border + 1.0;
        let drawn: [f64; 4] = std::array::from_fn(|side| match (edges[side], side < 2) {
            (false, _) => shown[side],
            (true, true) => shown[side] - past,
            (true, false) => shown[side] + past,
        });
        let paint_space = Affine::translate((-shown[0], -shown[1])) * to_picture.inverse();
        #[expect(clippy::cast_possible_truncation, reason = "a length in pixels")]
        let space = [across as f32, down as f32];
        let fill = to_picture * outline(drawn, radius);
        let bounds = IRect::covering(&fill, canvas);
        if !bounds.is_empty() {
            ops.push(VectorOp::Fill {
                path: Arc::new(fill),
                rule: FillRule::Nonzero,
                paint: box_paint(&self.look, paint_space, space),
                opacity: 1.0,
                bounds,
            });
        }
        let Some(line) = &self.look.border else {
            return;
        };
        let inset = border * 0.5;
        let centre = outline(
            [
                drawn[0] + inset,
                drawn[1] + inset,
                drawn[2] - inset,
                drawn[3] - inset,
            ],
            (radius - inset).max(0.0),
        );
        let style = StrokeStyle {
            width: border,
            join: LineJoin::Miter,
            miter_limit: 4.0,
            cap: LineCap::Butt,
            dash: line.dash.as_ref().map_or_else(Vec::new, |dash| {
                dash.pattern.iter().copied().map(f64::from).collect()
            }),
            dash_offset: line
                .dash
                .as_ref()
                .map_or(0.0, |dash| f64::from(dash.offset)),
        };
        let ring = stroke_outline(&centre, &style, to_picture);
        let bounds = IRect::covering(&ring, canvas);
        if !bounds.is_empty() {
            ops.push(VectorOp::Fill {
                path: Arc::new(ring),
                rule: FillRule::Nonzero,
                paint: solid(line.color, paint_space, space),
                opacity: 1.0,
                bounds,
            });
        }
    }
}

/// A rounded rectangle `[left, top, right, bottom]` from the end of its top-left corner,
/// clockwise, as SVG 2 draws `rect`.
fn outline([left, top, right, bottom]: [f64; 4], radius: f64) -> BezPath {
    let control = radius * KAPPA;
    let mut path = BezPath::new();
    path.move_to((left + radius, top));
    path.line_to((right - radius, top));
    if radius > 0.0 {
        path.curve_to(
            (right - radius + control, top),
            (right, top + radius - control),
            (right, top + radius),
        );
    }
    path.line_to((right, bottom - radius));
    if radius > 0.0 {
        path.curve_to(
            (right, bottom - radius + control),
            (right - radius + control, bottom),
            (right - radius, bottom),
        );
    }
    path.line_to((left + radius, bottom));
    if radius > 0.0 {
        path.curve_to(
            (left + radius - control, bottom),
            (left, bottom - radius + control),
            (left, bottom - radius),
        );
    }
    path.line_to((left, top + radius));
    if radius > 0.0 {
        path.curve_to(
            (left, top + radius - control),
            (left + radius - control, top),
            (left + radius, top),
        );
    }
    path.close_path();
    path
}

fn solid(color: [u8; 4], inverse: Affine, space: [f32; 2]) -> ScenePaint {
    ScenePaint {
        kind: PaintKind::Solid,
        a: [0.0; 2],
        b: [0.0; 2],
        spread: 0,
        stops: vec![SceneStop {
            offset: 0.0,
            color: color.map(|channel| f32::from(channel) / 255.0),
        }],
        inverse,
        space,
    }
}

fn box_paint(look: &TextBackground, inverse: Affine, space: [f32; 2]) -> ScenePaint {
    let Some(gradient) = &look.gradient else {
        return solid(look.color, inverse, space);
    };
    let (kind, a, b) = match gradient.kind {
        TextGradientKind::Linear { start, end } => (PaintKind::Linear, start, end),
        TextGradientKind::Radial { center, radius } => (PaintKind::Radial, center, [radius, 0.0]),
        TextGradientKind::Conic { center, angle } => (PaintKind::Conic, center, [angle, 0.0]),
    };
    ScenePaint {
        kind,
        a,
        b,
        spread: match (kind, gradient.spread) {
            (PaintKind::Conic, _) | (_, TextSpread::Pad) => 0,
            (_, TextSpread::Repeat) => 1,
            (_, TextSpread::Reflect) => 2,
        },
        stops: gradient
            .stops
            .iter()
            .map(|stop| SceneStop {
                offset: stop.offset,
                color: stop.color,
            })
            .collect(),
        inverse,
        space,
    }
}
