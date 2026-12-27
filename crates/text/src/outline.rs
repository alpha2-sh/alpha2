use std::ops::Range;

use alpha2_media::EmojiPolicy;
use rustybuzz::ttf_parser::{self, GlyphId, OutlineBuilder};

use crate::color;
use crate::coverage::{CoverageRaster, Window};
use crate::fonts::Faces;
use crate::layout::{PositionedGlyph, include};
use crate::runs;
use crate::types::TextRasterError;
use crate::work::{self, Work};

#[derive(Copy, Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct DrawingKey {
    pub(crate) face: usize,
    pub(crate) glyph: u16,
    pub(crate) shear: bool,
    pub(crate) bold: bool,
    pub(crate) embolden: u32,
    pub(crate) size: u32,
    pub(crate) foreground: [u8; 4],
}

pub(crate) fn drawing_key(shaping: &runs::Shaping, glyph: &PositionedGlyph) -> DrawingKey {
    let look = &shaping.looks[usize::from(glyph.look)];
    DrawingKey {
        face: glyph.font,
        glyph: glyph.glyph_index,
        shear: glyph.shear,
        bold: glyph.bold,
        embolden: unsigned_zero(look.embolden).to_bits(),
        size: glyph.size.to_bits(),
        foreground: look.fill.foreground(),
    }
}

fn unsigned_zero(value: f32) -> f32 {
    if value == 0.0 { 0.0 } else { value }
}

/// How far a synthetic bold outline reaches past the face's own on each side, in ems: half of
/// `FT_GlyphSlot_Embolden`'s strength of 1/24 em.
pub const SYNTHETIC_BOLD_OFFSET: f32 = 1.0 / 48.0;

/// The synthetic oblique shear in font units, y up: `x' = x + 0.25 y`, 14.04 degrees, CSS
/// Fonts 4's default oblique angle of 14 degrees within 0.05.
const OBLIQUE_SHEAR: f32 = 0.25;

/// An outline filled with the text paint, or under [`EmojiPolicy::Color`] a color form.
pub(crate) enum Drawing {
    Outline(Outline),
    Painting(color::Painting),
    Bitmap(color::Bitmap),
}

impl Drawing {
    /// COLR painting, else bitmap, else outline. The painting uses the text color opaque; its
    /// alpha applies to the whole glyph at composition.
    pub(crate) fn of(faces: &Faces<'_>, key: DrawingKey, policy: EmojiPolicy) -> Self {
        let face = &faces.parsed[key.face];
        if policy == EmojiPolicy::Color && faces.color[key.face] {
            let [red, green, blue, _] = key.foreground;
            let shear = if key.shear { OBLIQUE_SHEAR } else { 0.0 };
            if let Some(painting) =
                color::Painting::of(face, key.glyph, [red, green, blue, 255], shear)
            {
                return Self::Painting(painting);
            }
            if let Some(bitmap) = color::Bitmap::of(face, key.glyph, f32::from_bits(key.size)) {
                return Self::Bitmap(bitmap);
            }
        }
        let mut outline = Outline::of(face, key.glyph);
        let synthetic = if key.bold { SYNTHETIC_BOLD_OFFSET } else { 0.0 };
        let offset = synthetic + f32::from_bits(key.embolden);
        if offset > 0.0 {
            outline = outline.emboldened(f32::from(face.units_per_em()) * offset);
        }
        Self::Outline(if key.shear {
            outline.sheared(OBLIQUE_SHEAR)
        } else {
            outline
        })
    }

    /// Conservative `[x_min, y_min, x_max, y_max]` in font units.
    pub(crate) fn bounds(&self) -> Option<[f32; 4]> {
        match self {
            Self::Outline(outline) => outline.bounds,
            Self::Painting(painting) => painting.bounds(),
            Self::Bitmap(bitmap) => Some(bitmap.bounds()),
        }
    }

    /// Tight `[x_min, y_min, x_max, y_max]` in font units of what is actually drawn.
    pub(crate) fn ink_bounds(&self) -> Option<[f32; 4]> {
        match self {
            Self::Outline(outline) => outline.curve_bounds(),
            Self::Painting(painting) => painting.bounds(),
            Self::Bitmap(bitmap) => bitmap.ink_bounds(),
        }
    }

    /// Premultiplied RGBA8; empty for an outline.
    pub(crate) fn color_bytes_per_pixel(&self) -> u64 {
        match self {
            Self::Outline(_) => 0,
            Self::Painting(painting) => painting.bytes_per_pixel(),
            Self::Bitmap(_) => 4,
        }
    }

    pub(crate) fn charge(
        &self,
        work: &mut Work,
        origin: [f32; 2],
        scale: f32,
        pixels: PixelBox,
    ) -> Result<(), TextRasterError> {
        match self {
            Self::Outline(outline) => {
                work.charge(pixels.area().saturating_add(outline.steps_of_edges(scale)))
            }
            Self::Painting(painting) => painting.charge(work, origin, scale, pixels),
            Self::Bitmap(bitmap) => bitmap.charge(work, pixels),
        }
    }

    pub(crate) fn draw_color(&self, origin: [f32; 2], scale: f32, pixels: PixelBox) -> Vec<u8> {
        match self {
            Self::Outline(_) => Vec::new(),
            Self::Painting(painting) => painting.draw(origin, scale, pixels),
            Self::Bitmap(bitmap) => bitmap.draw(origin, scale, pixels),
        }
    }
}

/// A glyph outline in font units, y up.
#[derive(Default)]
pub(crate) struct Outline {
    pub(crate) segments: Vec<Segment>,
    /// Bounds of all points, control points included.
    pub(crate) bounds: Option<[f32; 4]>,
    pub(crate) contours: Vec<usize>,
}

#[derive(Clone, Copy)]
pub(crate) enum Segment {
    Line([f32; 2], [f32; 2]),
    Quad([f32; 2], [f32; 2], [f32; 2]),
    Cubic([f32; 2], [f32; 2], [f32; 2], [f32; 2]),
}

fn neighbours_that_differ(points: &[[f32; 2]]) -> Vec<Option<[[f32; 2]; 2]>> {
    let same = |left: usize, right: usize| {
        points[left].map(f32::to_bits) == points[right].map(f32::to_bits)
    };
    let count = points.len();
    let Some(start) = (1..count).find(|&index| !same(index - 1, index)) else {
        return vec![None; count];
    };
    let mut neighbours = vec![None; count];
    let mut before = start - 1;
    let mut run = start;
    while run < start + count {
        let end = (run + 1..start + count)
            .find(|&index| !same(index % count, run % count))
            .unwrap_or(start + count);
        for index in run..end {
            neighbours[index % count] = Some([points[before % count], points[end % count]]);
        }
        before = end - 1;
        run = end;
    }
    neighbours
}

fn bold_shift(
    point: [f32; 2],
    neighbours: Option<[[f32; 2]; 2]>,
    offset: f32,
    turn: f32,
) -> [f32; 2] {
    let Some([before, after]) = neighbours else {
        return [0.0; 2];
    };
    let unit = |[x, y]: [f32; 2]| {
        let length = (x * x + y * y).sqrt();
        ([x / length, y / length], length)
    };
    let (incoming, in_length) = unit([point[0] - before[0], point[1] - before[1]]);
    let (outgoing, out_length) = unit([after[0] - point[0], after[1] - point[1]]);
    let cosine = incoming[0] * outgoing[0] + incoming[1] * outgoing[1];
    if cosine <= -0.9375 {
        return [0.0; 2];
    }
    let bisector = [
        turn * -(incoming[1] + outgoing[1]),
        turn * (incoming[0] + outgoing[0]),
    ];
    let spread = 1.0 + cosine;
    let sine = turn * (incoming[0] * outgoing[1] - incoming[1] * outgoing[0]);
    let shortest = in_length.min(out_length);
    let scale = if offset * sine <= shortest * spread {
        offset / spread
    } else {
        shortest / sine
    };
    [bisector[0] * scale, bisector[1] * scale]
}

/// Pixel box in the layout box, right and bottom exclusive.
#[derive(Copy, Clone, Debug)]
pub(crate) struct PixelBox {
    pub(crate) left: i64,
    pub(crate) top: i64,
    pub(crate) right: i64,
    pub(crate) bottom: i64,
}

impl PixelBox {
    pub(crate) fn moved_onto(self, canvas: Window, margin: [u32; 2]) -> Window {
        let at = |side: i64, margin: u32| {
            usize::try_from(side.saturating_add(i64::from(margin))).unwrap_or(0)
        };
        Window {
            left: at(self.left, margin[0]),
            top: at(self.top, margin[1]),
            right: at(self.right, margin[0]),
            bottom: at(self.bottom, margin[1]),
        }
        .within(canvas)
    }

    pub(crate) fn area(self) -> u64 {
        let side = |from: i64, to: i64| u64::try_from(to.saturating_sub(from)).unwrap_or(0);
        side(self.left, self.right).saturating_mul(side(self.top, self.bottom))
    }

    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn of(bounds: [f32; 4], origin: [f32; 2], scale: f32) -> Self {
        let [x_min, y_min, x_max, y_max] = bounds;
        // Same expression as `Outline::draw`, so every point lands inside.
        Self {
            left: (origin[0] + x_min * scale).floor() as i64,
            top: (origin[1] - y_max * scale).floor() as i64,
            right: (origin[0] + x_max * scale).ceil() as i64,
            bottom: (origin[1] - y_min * scale).ceil() as i64,
        }
    }
}

#[cfg(test)]
thread_local! {
    // Already `const`; clippy misreads the emulated-TLS expansion used on Android.
    #[allow(clippy::missing_const_for_thread_local)]
    pub(crate) static OUTLINES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Outline {
    pub(crate) fn of(face: &ttf_parser::Face<'_>, glyph: u16) -> Self {
        #[cfg(test)]
        OUTLINES_READ.with(|read| read.set(read.get() + 1));
        let mut sink = OutlineSink::default();
        face.outline_glyph(GlyphId(glyph), &mut sink);
        sink.close();
        if sink.overflow {
            return Self::default();
        }
        sink.outline
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub(crate) fn draw(&self, origin: [f32; 2], scale: f32, pixels: PixelBox) -> Vec<u8> {
        let width = usize::try_from(pixels.right - pixels.left).unwrap_or(0);
        let height = usize::try_from(pixels.bottom - pixels.top).unwrap_or(0);
        let (left, top) = (pixels.left as f32, pixels.top as f32);
        let raster = self.raster(width, height, |[x, y]| {
            [origin[0] + x * scale - left, (origin[1] - y * scale) - top]
        });
        let mut alpha = vec![0_u8; width * height];
        raster.read(|index, coverage| {
            alpha[index] = (coverage.min(1.0) * 255.0).round() as u8;
        });
        alpha
    }
}

impl Outline {
    pub(crate) fn sheared(self, shear: f32) -> Self {
        let map = |[x, y]: [f32; 2]| [x + shear * y, y];
        let segments = self
            .segments
            .into_iter()
            .map(|segment| match segment {
                Segment::Line(from, to) => Segment::Line(map(from), map(to)),
                Segment::Quad(from, control, to) => Segment::Quad(map(from), map(control), map(to)),
                Segment::Cubic(from, first, second, to) => {
                    Segment::Cubic(map(from), map(first), map(second), map(to))
                }
            })
            .collect::<Vec<_>>();
        let mut bounds = None;
        for segment in &segments {
            let points: &[[f32; 2]] = match segment {
                Segment::Line(from, to) => &[*from, *to],
                Segment::Quad(from, control, to) => &[*from, *control, *to],
                Segment::Cubic(from, first, second, to) => &[*from, *first, *second, *to],
            };
            for &[x, y] in points {
                include(&mut bounds, [x, y, x, y]);
            }
        }
        Self {
            segments,
            bounds,
            contours: self.contours,
        }
    }

    pub(crate) fn emboldened(self, offset: f32) -> Self {
        let ranges = (0..self.contours.len())
            .map(|index| {
                let end = self
                    .contours
                    .get(index + 1)
                    .copied()
                    .unwrap_or(self.segments.len());
                self.contours[index]..end
            })
            .filter(|range| !range.is_empty())
            .collect::<Vec<_>>();
        let points = |range: &Range<usize>| {
            let mut points = Vec::new();
            for segment in &self.segments[range.clone()] {
                match segment {
                    Segment::Line(from, _) => points.push(*from),
                    Segment::Quad(from, control, _) => points.extend([*from, *control]),
                    Segment::Cubic(from, first, second, _) => {
                        points.extend([*from, *first, *second]);
                    }
                }
            }
            points
        };
        let contours = ranges.iter().map(points).collect::<Vec<_>>();
        let mut area = 0.0_f32;
        for points in &contours {
            for (index, &[x, y]) in points.iter().enumerate() {
                let [next_x, next_y] = points[(index + 1) % points.len()];
                area += x * next_y - next_x * y;
            }
        }
        if area == 0.0 || !area.is_finite() {
            return self;
        }
        let turn = if area < 0.0 { 1.0 } else { -1.0 };
        let mut segments = Vec::with_capacity(self.segments.len());
        for (range, points) in ranges.iter().zip(&contours) {
            let closed = match self.segments[range.end - 1] {
                Segment::Line(_, to) | Segment::Quad(_, _, to) | Segment::Cubic(_, _, _, to) => {
                    to.map(f32::to_bits) == points[0].map(f32::to_bits)
                }
            };
            if !closed {
                segments.extend_from_slice(&self.segments[range.clone()]);
                continue;
            }
            let moved = points
                .iter()
                .zip(neighbours_that_differ(points))
                .map(|(&point, neighbours)| {
                    let shift = bold_shift(point, neighbours, offset, turn);
                    [point[0] + shift[0], point[1] + shift[1]]
                })
                .collect::<Vec<_>>();
            let point = |at: usize| moved[at % moved.len()];
            let mut at = 0;
            for segment in &self.segments[range.clone()] {
                segments.push(match segment {
                    Segment::Line(..) => Segment::Line(point(at), point(at + 1)),
                    Segment::Quad(..) => Segment::Quad(point(at), point(at + 1), point(at + 2)),
                    Segment::Cubic(..) => {
                        Segment::Cubic(point(at), point(at + 1), point(at + 2), point(at + 3))
                    }
                });
                at += match segment {
                    Segment::Line(..) => 1,
                    Segment::Quad(..) => 2,
                    Segment::Cubic(..) => 3,
                };
            }
        }
        let mut bounds = None;
        for segment in &segments {
            let points: &[[f32; 2]] = match segment {
                Segment::Line(from, to) => &[*from, *to],
                Segment::Quad(from, control, to) => &[*from, *control, *to],
                Segment::Cubic(from, first, second, to) => &[*from, *first, *second, *to],
            };
            for &[x, y] in points {
                include(&mut bounds, [x, y, x, y]);
            }
        }
        let contours = ranges.iter().map(|range| range.start).collect();
        Self {
            segments,
            bounds,
            contours,
        }
    }

    /// Bounds of the curves themselves (endpoints and extrema), tighter than `bounds`.
    pub(crate) fn curve_bounds(&self) -> Option<[f32; 4]> {
        let mut bounds = None;
        let mut hold = |[x, y]: [f32; 2]| include(&mut bounds, [x, y, x, y]);
        for segment in &self.segments {
            match *segment {
                Segment::Line(from, to) => {
                    hold(from);
                    hold(to);
                }
                Segment::Quad(from, control, to) => {
                    hold(from);
                    hold(to);
                    for axis in 0..2 {
                        let curvature = from[axis] - 2.0 * control[axis] + to[axis];
                        let t = (from[axis] - control[axis]) / curvature;
                        if t > 0.0 && t < 1.0 {
                            hold(std::array::from_fn(|axis| {
                                let u = 1.0 - t;
                                u * u * from[axis] + 2.0 * u * t * control[axis] + t * t * to[axis]
                            }));
                        }
                    }
                }
                Segment::Cubic(from, first, second, to) => {
                    hold(from);
                    hold(to);
                    for axis in 0..2 {
                        let [p0, p1, p2, p3] = [from[axis], first[axis], second[axis], to[axis]];
                        for t in quadratic_roots(
                            -p0 + 3.0 * (p1 - p2) + p3,
                            2.0 * (p0 - 2.0 * p1 + p2),
                            p1 - p0,
                        )
                        .into_iter()
                        .flatten()
                        .filter(|t| *t > 0.0 && *t < 1.0)
                        {
                            hold(std::array::from_fn(|axis| {
                                let u = 1.0 - t;
                                u * u * u * from[axis]
                                    + 3.0 * u * u * t * first[axis]
                                    + 3.0 * u * t * t * second[axis]
                                    + t * t * t * to[axis]
                            }));
                        }
                    }
                }
            }
        }
        bounds
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub(crate) fn steps_of_edges(&self, scale: f32) -> u64 {
        let polygon_length = |points: &[[f32; 2]]| {
            points
                .array_windows()
                .map(|[[from_x, from_y], [to_x, to_y]]| {
                    (to_x - from_x).abs() + (to_y - from_y).abs()
                })
                .sum::<f32>()
        };
        let length = self
            .segments
            .iter()
            .map(|segment| match *segment {
                Segment::Line(from, to) => polygon_length(&[from, to]),
                Segment::Quad(from, control, to) => polygon_length(&[from, control, to]),
                Segment::Cubic(from, first, second, to) => {
                    polygon_length(&[from, first, second, to])
                }
            })
            .sum::<f32>();
        work::SEGMENT * self.segments.len() as u64 + (work::EDGE_PIXEL * length * scale) as u64
    }

    pub(crate) fn raster(
        &self,
        width: usize,
        height: usize,
        at: impl Fn([f32; 2]) -> [f32; 2],
    ) -> CoverageRaster {
        let mut raster = CoverageRaster::new(width, height);
        self.add_to(&mut raster, at);
        raster
    }

    pub(crate) fn add_to(&self, raster: &mut CoverageRaster, at: impl Fn([f32; 2]) -> [f32; 2]) {
        for segment in &self.segments {
            match *segment {
                Segment::Line(from, to) => raster.line(at(from), at(to)),
                Segment::Quad(from, control, to) => raster.quad(at(from), at(control), at(to)),
                Segment::Cubic(from, first, second, to) => {
                    raster.cubic([at(from), at(first), at(second), at(to)]);
                }
            }
        }
    }
}

/// Real roots of `a t^2 + b t + c`; non-finite results count as none.
fn quadratic_roots(a: f32, b: f32, c: f32) -> [Option<f32>; 2] {
    let finite = |t: f32| t.is_finite().then_some(t);
    if a.abs() <= f32::EPSILON * (b.abs() + c.abs()) {
        return [finite(-c / b), None];
    }
    let discriminant = b * b - 4.0 * a * c;
    if discriminant < 0.0 {
        return [None, None];
    }
    let root = discriminant.sqrt();
    [
        finite((-b + root) / (2.0 * a)),
        finite((-b - root) / (2.0 * a)),
    ]
}

/// Most segments and contours one glyph outline may hold; a glyph past it draws nothing.
pub(crate) const MAX_GLYPH_SEGMENTS: usize = 65_536;

#[derive(Default)]
pub(crate) struct OutlineSink {
    pub(crate) outline: Outline,
    pub(crate) start: [f32; 2],
    pub(crate) pen: [f32; 2],
    pub(crate) overflow: bool,
}

impl OutlineSink {
    /// Whether another segment fits; the font parser cannot be stopped, so past the limit the
    /// sink only stops recording.
    pub(crate) fn room(&mut self) -> bool {
        self.overflow |=
            self.outline.segments.len() + self.outline.contours.len() >= MAX_GLYPH_SEGMENTS;
        !self.overflow
    }

    pub(crate) fn include(&mut self, points: &[[f32; 2]]) {
        for &[x, y] in points {
            let bounds = self.outline.bounds.get_or_insert([x, y, x, y]);
            *bounds = [
                bounds[0].min(x),
                bounds[1].min(y),
                bounds[2].max(x),
                bounds[3].max(y),
            ];
        }
    }
}

impl OutlineBuilder for OutlineSink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close();
        if !self.room() {
            return;
        }
        self.outline.contours.push(self.outline.segments.len());
        self.start = [x, y];
        self.pen = [x, y];
    }

    fn line_to(&mut self, x: f32, y: f32) {
        if !self.room() {
            return;
        }
        let to = [x, y];
        self.include(&[self.pen, to]);
        self.outline.segments.push(Segment::Line(self.pen, to));
        self.pen = to;
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        if !self.room() {
            return;
        }
        let (control, to) = ([x1, y1], [x, y]);
        self.include(&[self.pen, control, to]);
        self.outline
            .segments
            .push(Segment::Quad(self.pen, control, to));
        self.pen = to;
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        if !self.room() {
            return;
        }
        let (first, second, to) = ([x1, y1], [x2, y2], [x, y]);
        self.include(&[self.pen, first, second, to]);
        self.outline
            .segments
            .push(Segment::Cubic(self.pen, first, second, to));
        self.pen = to;
    }

    fn close(&mut self) {
        // A contour already back at its start needs no closing line.
        if self.pen.map(f32::to_bits) != self.start.map(f32::to_bits) {
            self.line_to(self.start[0], self.start[1]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::neighbours_that_differ;

    #[test]
    fn neighbours_match_the_walk() {
        let mut random = 1_u64;
        for contour in 0..2_000 {
            let count = contour % 13;
            let points = (0..count)
                .map(|_| {
                    random = random
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1);
                    [[0.0, 0.0], [0.0, 1.0], [-0.0, 1.0]]
                        [usize::try_from(random >> 33).unwrap() % 3]
                })
                .collect::<Vec<[f32; 2]>>();
            let walked = (0..count)
                .map(|index| {
                    let differs = |other: &[f32; 2]| {
                        other.map(f32::to_bits) != points[index].map(f32::to_bits)
                    };
                    let before = (1..count)
                        .map(|back| points[(index + count - back) % count])
                        .find(differs)?;
                    let after = (1..count)
                        .map(|ahead| points[(index + ahead) % count])
                        .find(differs)?;
                    Some([before, after])
                })
                .collect::<Vec<_>>();
            let bits = |found: Vec<Option<[[f32; 2]; 2]>>| {
                found
                    .into_iter()
                    .map(|found| found.map(|pair| pair.map(|point| point.map(f32::to_bits))))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                bits(neighbours_that_differ(&points)),
                bits(walked),
                "{points:?}"
            );
        }
    }
}
