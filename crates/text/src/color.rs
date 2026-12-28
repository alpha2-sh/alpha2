//! Color glyphs (COLR v0/v1 paintings and CBDT or sbix bitmaps) drawn to premultiplied RGBA.
//!
//! Arithmetic is plain `f32` with no fused operations and `libm` for `atan2f`, so native and wasm
//! give the same bytes. The text color is used only where the font asks for it (palette index
//! 0xFFFF); its alpha applies to the whole glyph at composition.

use std::io::Cursor;
use std::ops::Range;

use rustybuzz::ttf_parser::colr::{ClipBox, CompositeMode, GradientExtend, Paint, Painter};
use rustybuzz::ttf_parser::{
    self, GlyphId, NormalizedCoordinate, RasterImageFormat, RgbaColor, Transform,
};

use super::{MAX_GLYPH_SEGMENTS, Outline, PixelBox, Segment, TextRasterError};
use crate::coverage::{CoverageRaster, Window};
use crate::work::{self, Work};

/// Premultiplied RGBA, each in `[0, 1]`.
type Color = [f32; 4];

/// One COLR glyph's recorded paint calls, in font units, y up.
pub(super) struct Painting {
    outlines: Vec<Outline>,
    commands: Vec<Command>,
    /// `[x_min, y_min, x_max, y_max]` over every outline and clip box; `None` when empty.
    bounds: Option<[f32; 4]>,
}

#[derive(Copy, Clone)]
struct Shape {
    outline: usize,
    transform: Transform,
}

enum Command {
    /// Fills the clip (and `shape` within it) with `fill` in the space of `transform`.
    Fill {
        shape: Option<Shape>,
        transform: Transform,
        fill: Fill,
    },
    PushClip(Shape),
    PopClip,
    /// Paints into a new layer until [`Command::PopLayer`] composites it in this mode.
    PushLayer(CompositeMode),
    PopLayer,
}

enum Fill {
    Solid(Color),
    Linear {
        start: [f32; 2],
        end: [f32; 2],
        line: ColorLine,
    },
    Radial {
        start: [f32; 2],
        start_radius: f32,
        end: [f32; 2],
        end_radius: f32,
        line: ColorLine,
    },
    /// Counter-clockwise around `center`, angles in degrees.
    Sweep {
        center: [f32; 2],
        start_angle: f32,
        end_angle: f32,
        line: ColorLine,
    },
}

struct ColorLine {
    stops: Vec<(f32, Color)>,
    extend: GradientExtend,
}

impl Painting {
    /// Records the COLR painting of `glyph`, using `foreground` (straight RGBA) for the text
    /// color. `None` when there is no painting or it draws nothing.
    /// The painting is sheared by `x += shear * y` in font units.
    pub(super) fn of(
        face: &ttf_parser::Face<'_>,
        glyph: u16,
        foreground: [u8; 4],
        shear: f32,
    ) -> Option<Self> {
        if !face.is_color_glyph(GlyphId(glyph)) {
            return None;
        }
        let mut recorder = Recorder {
            face,
            painting: Self {
                outlines: Vec::new(),
                commands: Vec::new(),
                bounds: None,
            },
            segments: 0,
            transform: Transform {
                c: shear,
                ..Transform::default()
            },
            transforms: Vec::new(),
            pending: None,
            layers: 0,
            overflow: false,
        };
        let [red, green, blue, alpha] = foreground;
        face.paint_color_glyph(
            GlyphId(glyph),
            0,
            RgbaColor::new(red, green, blue, alpha),
            &mut recorder,
        )?;
        let painting = recorder.painting;
        (painting.bounds.is_some() && !recorder.overflow).then_some(painting)
    }

    /// `[x_min, y_min, x_max, y_max]` in font units.
    pub(super) fn bounds(&self) -> Option<[f32; 4]> {
        self.bounds
    }

    /// Bytes [`Painting::draw`] holds per pixel at its peak: an RGBA `f32` plane for the base
    /// and each open layer, a coverage plane per open clip and for a shape, the raster's cells
    /// and the RGBA8 result.
    pub(super) fn bytes_per_pixel(&self) -> u64 {
        let [layers, clips] = self.most_open_layers_and_clips();
        16 * (1 + layers) + 4 * clips + 8 + 4
    }

    fn most_open_layers_and_clips(&self) -> [u64; 2] {
        let (mut layers, mut clips) = (0_u64, 0_u64);
        let mut deepest = [0_u64; 2];
        for command in &self.commands {
            match command {
                Command::PushLayer(_) => layers += 1,
                Command::PopLayer => layers = layers.saturating_sub(1),
                Command::PushClip(_) => clips += 1,
                Command::PopClip => clips = clips.saturating_sub(1),
                Command::Fill { .. } => {}
            }
            deepest = [deepest[0].max(layers), deepest[1].max(clips)];
        }
        deepest
    }

    fn reach_of_each_command_and_of_closing_what_is_left_open(&self, place: &Place) -> Vec<Reach> {
        let whole = Window::whole(place.width, place.height);
        let over_the_box = self.commands.len().saturating_mul(whole.area()) <= WHOLE_BOX_PIXELS;
        let window = |shape: Shape| {
            if over_the_box {
                whole
            } else {
                self.window(shape, place)
            }
        };
        let mut clips = Vec::<Window>::new();
        let mut layers = vec![(Window::default(), CompositeMode::SourceOver)];
        let mut reaches = Vec::with_capacity(self.commands.len());
        for command in &self.commands {
            let clip = clips.last().copied().unwrap_or(whole);
            let mut reach = Reach::default();
            match command {
                Command::Fill { shape, .. } => {
                    reach.shape_or_closed_layer = shape.map_or(whole, window);
                    reach.changed = reach.shape_or_closed_layer.within(clip);
                    let painted = &mut layers.last_mut().expect("the base layer stays").0;
                    *painted = painted.joined(reach.changed);
                }
                Command::PushClip(shape) => {
                    reach.shape_or_closed_layer = window(*shape);
                    reach.changed = reach.shape_or_closed_layer.within(clip);
                    clips.push(reach.changed);
                }
                Command::PopClip => {
                    clips.pop();
                }
                Command::PushLayer(mode) => layers.push((Window::default(), *mode)),
                Command::PopLayer => reach = close_layer(&mut layers, clip),
            }
            reaches.push(reach);
        }
        while layers.len() > 1 {
            reaches.push(close_layer(&mut layers, whole));
        }
        reaches
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn window(&self, shape: Shape, place: &Place) -> Window {
        let Some(bounds) = self.outlines[shape.outline].bounds else {
            return Window::default();
        };
        let corners = corners(bounds).map(|corner| place.pixel(apply(shape.transform, corner)));
        let side = |axis: usize, pick: fn(f32, f32) -> f32| {
            corners
                .iter()
                .map(|corner| corner[axis])
                .reduce(pick)
                .unwrap_or(0.0)
        };
        Window {
            left: side(0, f32::min).floor() as usize,
            top: side(1, f32::min).floor() as usize,
            right: side(0, f32::max).ceil() as usize,
            bottom: side(1, f32::max).ceil() as usize,
        }
        .within(Window::whole(place.width, place.height))
    }

    pub(super) fn charge(
        &self,
        work: &mut Work,
        origin: [f32; 2],
        scale: f32,
        pixels: PixelBox,
    ) -> Result<(), TextRasterError> {
        let place = Place::of(origin, scale, pixels);
        let [layers, _] = self.most_open_layers_and_clips();
        work.charge((1 + layers) * (place.width * place.height) as u64)?;
        for (index, reach) in self
            .reach_of_each_command_and_of_closing_what_is_left_open(&place)
            .into_iter()
            .enumerate()
        {
            work.charge(
                work::PAINT_COMMAND
                    + reach.shape_or_closed_layer.area() as u64
                    + work::PAINT_PIXEL * reach.changed.area() as u64,
            )?;
            let shape = match self.commands.get(index) {
                Some(Command::Fill { shape, .. }) => *shape,
                Some(Command::PushClip(shape)) => Some(*shape),
                _ => None,
            };
            if let Some(shape) = shape {
                let Transform { a, b, c, d, .. } = shape.transform;
                let scale = scale * (a.abs() + b.abs()).max(c.abs() + d.abs());
                work.charge(self.outlines[shape.outline].steps_of_edges(scale))?;
            }
        }
        Ok(())
    }

    /// Draws over `pixels` as premultiplied RGBA8 rows.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub(super) fn draw(&self, origin: [f32; 2], scale: f32, pixels: PixelBox) -> Vec<u8> {
        let place = Place::of(origin, scale, pixels);
        let mut canvas = Canvas {
            width: place.width,
            raster: CoverageRaster::new(place.width, place.height),
            layers: vec![Layer::new(&place)],
            clip_products: Vec::new(),
            transparent_layers: Vec::new(),
        };
        let reaches = self.reach_of_each_command_and_of_closing_what_is_left_open(&place);
        for (command, &reach) in self.commands.iter().zip(&reaches) {
            match command {
                Command::Fill {
                    shape,
                    transform,
                    fill,
                } => {
                    if let Some(inverse) = invert(*transform) {
                        let shape =
                            shape.map(|shape| self.coverage(shape, &place, reach, &mut canvas));
                        canvas.fill(reach.changed, shape.as_ref(), |x, y| {
                            fill.at(apply(inverse, place.font_point(x, y)))
                        });
                    }
                }
                Command::PushClip(shape) => {
                    let mut clip = self.coverage(*shape, &place, reach, &mut canvas);
                    if let Some(outer) = canvas.clip_products.last() {
                        clip = clip.times(outer, reach.changed);
                    }
                    canvas.clip_products.push(clip);
                }
                Command::PopClip => {
                    canvas.clip_products.pop();
                }
                Command::PushLayer(mode) => {
                    let layer = canvas
                        .transparent_layers
                        .pop()
                        .unwrap_or_else(|| Layer::new(&place));
                    canvas.layers.push(Layer {
                        mode: *mode,
                        ..layer
                    });
                }
                Command::PopLayer => canvas.close_layer(reach),
            }
        }
        canvas.clip_products.clear();
        for &reach in &reaches[self.commands.len()..] {
            canvas.close_layer(reach);
        }
        let mut rgba8 = vec![0_u8; place.width * place.height * 4];
        let pixels = &canvas.layers[0].pixels;
        for (pixel, color) in rgba8.as_chunks_mut::<4>().0.iter_mut().zip(pixels) {
            for (byte, channel) in pixel.iter_mut().zip(color) {
                *byte = (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
        rgba8
    }

    fn coverage(
        &self,
        shape: Shape,
        place: &Place,
        reach: Reach,
        canvas: &mut Canvas,
    ) -> WindowCoverage {
        let window = reach.shape_or_closed_layer;
        let mut values = Vec::with_capacity(window.area());
        if window.area() > 0 {
            self.outlines[shape.outline].add_to(&mut canvas.raster, |at| {
                place.pixel(apply(shape.transform, at))
            });
            canvas
                .raster
                .drain(window, |_, value| values.push(value.min(1.0)));
        }
        WindowCoverage { window, values }
    }
}

#[derive(Copy, Clone, Default)]
struct Reach {
    shape_or_closed_layer: Window,
    changed: Window,
}

fn close_layer(layers: &mut Vec<(Window, CompositeMode)>, clip: Window) -> Reach {
    if layers.len() < 2 {
        return Reach::default();
    }
    let (source, mode) = layers.pop().expect("two layers");
    let backdrop = &mut layers.last_mut().expect("one layer").0;
    let changed = if keeps_the_backdrop_of_a_transparent_source(mode) {
        source
    } else {
        source.joined(*backdrop)
    };
    let drawn = changed.within(clip);
    *backdrop = backdrop.joined(drawn);
    Reach {
        shape_or_closed_layer: source,
        changed: drawn,
    }
}

fn keeps_the_backdrop_of_a_transparent_source(mode: CompositeMode) -> bool {
    !matches!(
        mode,
        CompositeMode::Clear
            | CompositeMode::Source
            | CompositeMode::SourceIn
            | CompositeMode::SourceOut
            | CompositeMode::DestinationIn
            | CompositeMode::DestinationAtop
    )
}

struct Layer {
    pixels: Vec<Color>,
    mode: CompositeMode,
}

impl Layer {
    fn new(place: &Place) -> Self {
        Self {
            pixels: vec![[0.0; 4]; place.width * place.height],
            mode: CompositeMode::SourceOver,
        }
    }
}

struct WindowCoverage {
    window: Window,
    values: Vec<f32>,
}

impl WindowCoverage {
    fn row(&self, y: usize, columns: &Range<usize>) -> &[f32] {
        let start = (y - self.window.top) * self.window.width();
        &self.values
            [start + columns.start - self.window.left..start + columns.end - self.window.left]
    }

    fn times(&self, other: &Self, window: Window) -> Self {
        let values = window
            .rows()
            .flat_map(|(y, columns)| {
                let pairs = self.row(y, &columns).iter().zip(other.row(y, &columns));
                pairs
                    .map(|(value, other)| value * other)
                    .collect::<Vec<_>>()
            })
            .collect();
        Self { window, values }
    }
}

struct Canvas {
    width: usize,
    raster: CoverageRaster,
    layers: Vec<Layer>,
    clip_products: Vec<WindowCoverage>,
    transparent_layers: Vec<Layer>,
}

impl Canvas {
    fn fill(
        &mut self,
        window: Window,
        shape: Option<&WindowCoverage>,
        color: impl Fn(usize, usize) -> Color,
    ) {
        let layer = &mut self.layers.last_mut().expect("the base layer stays").pixels;
        for (y, columns) in window.rows() {
            let clip = self.clip_products.last().map(|clip| clip.row(y, &columns));
            let shape = shape.map(|shape| shape.row(y, &columns));
            let row = &mut layer[y * self.width..][columns.clone()];
            for (index, pixel) in row.iter_mut().enumerate() {
                let mut covered = clip.map_or(1.0, |clip| clip[index]);
                if let Some(shape) = shape {
                    covered *= shape[index];
                }
                if covered <= 0.0 {
                    continue;
                }
                *pixel = composite(
                    CompositeMode::SourceOver,
                    color(columns.start + index, y).map(|channel| channel * covered),
                    *pixel,
                );
            }
        }
    }

    fn close_layer(&mut self, reach: Reach) {
        if self.layers.len() < 2 {
            return;
        }
        let mut source = self.layers.pop().expect("two layers");
        let mode = source.mode;
        let backdrop = &mut self.layers.last_mut().expect("one layer").pixels;
        for (y, columns) in reach.changed.rows() {
            let clip = self.clip_products.last().map(|clip| clip.row(y, &columns));
            let row = y * self.width;
            let pixels = &mut backdrop[row..][columns.clone()];
            for (index, (pixel, source)) in pixels
                .iter_mut()
                .zip(&source.pixels[row..][columns])
                .enumerate()
            {
                let mixed = composite(mode, *source, *pixel);
                let within = clip.map_or(1.0, |clip| clip[index]);
                *pixel = if within >= 1.0 {
                    mixed
                } else {
                    std::array::from_fn(|channel| {
                        pixel[channel] + (mixed[channel] - pixel[channel]) * within
                    })
                };
            }
        }
        for (y, columns) in reach.shape_or_closed_layer.rows() {
            source.pixels[y * self.width..][columns].fill([0.0; 4]);
        }
        self.transparent_layers.push(source);
    }
}

/// A glyph's pixel box, with `origin` in layout pixels (y down) and `scale` pixels per font unit.
struct Place {
    origin: [f32; 2],
    scale: f32,
    left: f32,
    top: f32,
    width: usize,
    height: usize,
}

impl Place {
    #[allow(clippy::cast_precision_loss)]
    fn of(origin: [f32; 2], scale: f32, pixels: PixelBox) -> Self {
        Self {
            origin,
            scale,
            left: pixels.left as f32,
            top: pixels.top as f32,
            width: usize::try_from(pixels.right - pixels.left).unwrap_or(0),
            height: usize::try_from(pixels.bottom - pixels.top).unwrap_or(0),
        }
    }

    /// Font units to box pixels, with the same expression as `Outline::draw`.
    fn pixel(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        [
            self.origin[0] + x * self.scale - self.left,
            (self.origin[1] - y * self.scale) - self.top,
        ]
    }

    #[allow(clippy::cast_precision_loss)]
    fn font_point(&self, x: usize, y: usize) -> [f32; 2] {
        let x = self.left + x as f32 + 0.5;
        let y = self.top + y as f32 + 0.5;
        [
            (x - self.origin[0]) / self.scale,
            (self.origin[1] - y) / self.scale,
        ]
    }
}

struct Recorder<'f, 'a> {
    face: &'f ttf_parser::Face<'a>,
    painting: Painting,
    transform: Transform,
    transforms: Vec<Transform>,
    /// Outline for the next fill or clip (v0 fills it directly, v1 clips to it first).
    pending: Option<Shape>,
    segments: usize,
    /// Open layers.
    layers: usize,
    /// Set once the painting passes a budget; it is then dropped.
    overflow: bool,
}

/// Most commands and outlines one recorded painting may hold.
const MAX_PAINT_COMMANDS: usize = 4_096;

const MAX_PAINT_SEGMENTS: usize = 4 * MAX_GLYPH_SEGMENTS;

const WHOLE_BOX_PIXELS: usize = 1 << 18;

/// Most layers a painting may nest; each takes 16 bytes per pixel of the glyph box.
const MAX_PAINT_LAYERS: usize = 8;

/// Largest bitmap strike decoded, in pixels.
const MAX_STRIKE_PIXELS: u64 = 1 << 20;

impl Recorder<'_, '_> {
    /// Records `command` unless the painting is past its budget.
    fn push(&mut self, command: Command) {
        self.overflow |=
            self.painting.commands.len() + self.painting.outlines.len() >= MAX_PAINT_COMMANDS;
        if !self.overflow {
            self.painting.commands.push(command);
        }
    }

    fn add(&mut self, outline: Outline) -> Shape {
        self.segments += outline.segments.len();
        self.overflow |= self.segments > MAX_PAINT_SEGMENTS;
        if self.overflow {
            return Shape {
                outline: 0,
                transform: self.transform,
            };
        }
        if let Some(bounds) = outline.bounds {
            for corner in corners(bounds) {
                let [x, y] = apply(self.transform, corner);
                self.overflow |= !(x.is_finite() && y.is_finite());
                let bounds = self.painting.bounds.get_or_insert([x, y, x, y]);
                *bounds = [
                    bounds[0].min(x),
                    bounds[1].min(y),
                    bounds[2].max(x),
                    bounds[3].max(y),
                ];
            }
        }
        self.painting.outlines.push(outline);
        Shape {
            outline: self.painting.outlines.len() - 1,
            transform: self.transform,
        }
    }
}

impl<'a> Painter<'a> for Recorder<'_, 'a> {
    fn outline_glyph(&mut self, glyph_id: GlyphId) {
        if self.overflow {
            return;
        }
        let outline = Outline::of(self.face, glyph_id.0);
        self.pending = Some(self.add(outline));
    }

    fn paint(&mut self, paint: Paint<'a>) {
        let fill = Fill::of(&paint, self.face.variation_coordinates());
        let shape = self.pending.take();
        self.push(Command::Fill {
            shape,
            transform: self.transform,
            fill,
        });
    }

    fn push_clip(&mut self) {
        let shape = match self.pending.take() {
            Some(shape) => shape,
            None => self.add(Outline::default()),
        };
        self.push(Command::PushClip(shape));
    }

    fn push_clip_box(&mut self, clip_box: ClipBox) {
        let ClipBox {
            x_min,
            y_min,
            x_max,
            y_max,
        } = clip_box;
        let corners = [
            [x_min, y_min],
            [x_max, y_min],
            [x_max, y_max],
            [x_min, y_max],
        ];
        let outline = Outline {
            segments: (0..4)
                .map(|index| Segment::Line(corners[index], corners[(index + 1) % 4]))
                .collect(),
            bounds: Some([x_min, y_min, x_max, y_max]),
            contours: vec![0],
        };
        let shape = self.add(outline);
        self.push(Command::PushClip(shape));
    }

    fn pop_clip(&mut self) {
        self.push(Command::PopClip);
    }

    fn push_layer(&mut self, mode: CompositeMode) {
        self.layers += 1;
        self.overflow |= self.layers > MAX_PAINT_LAYERS;
        self.push(Command::PushLayer(mode));
    }

    fn pop_layer(&mut self) {
        self.layers = self.layers.saturating_sub(1);
        self.push(Command::PopLayer);
    }

    fn push_transform(&mut self, transform: Transform) {
        self.transforms.push(self.transform);
        self.transform = Transform::combine(self.transform, transform);
    }

    fn pop_transform(&mut self) {
        if let Some(transform) = self.transforms.pop() {
            self.transform = transform;
        }
    }
}

impl Fill {
    fn of<'a>(paint: &Paint<'a>, variation: &'a [NormalizedCoordinate]) -> Self {
        match paint {
            Paint::Solid(color) => Self::Solid(premultiply(*color)),
            Paint::LinearGradient(gradient) => {
                let start = [gradient.x0, gradient.y0];
                let along = [gradient.x1 - gradient.x0, gradient.y1 - gradient.y0];
                // The color line ends at `p1` projected onto the line through `p0`
                // perpendicular to `p0 p2`.
                let normal = [gradient.y2 - gradient.y0, gradient.x0 - gradient.x2];
                let length = dot(normal, normal);
                let end = if length == 0.0 {
                    [gradient.x1, gradient.y1]
                } else {
                    let reach = dot(along, normal) / length;
                    [start[0] + normal[0] * reach, start[1] + normal[1] * reach]
                };
                Self::Linear {
                    start,
                    end,
                    line: ColorLine::of(gradient.stops(0, variation), gradient.extend),
                }
            }
            Paint::RadialGradient(gradient) => Self::Radial {
                start: [gradient.x0, gradient.y0],
                start_radius: gradient.r0,
                end: [gradient.x1, gradient.y1],
                end_radius: gradient.r1,
                line: ColorLine::of(gradient.stops(0, variation), gradient.extend),
            },
            // The table gives angles in half turns.
            Paint::SweepGradient(gradient) => Self::Sweep {
                center: [gradient.center_x, gradient.center_y],
                start_angle: gradient.start_angle * 180.0,
                end_angle: gradient.end_angle * 180.0,
                line: ColorLine::of(gradient.stops(0, variation), gradient.extend),
            },
        }
    }

    fn at(&self, at: [f32; 2]) -> Color {
        match self {
            Self::Solid(color) => *color,
            Self::Linear { start, end, line } => {
                let along = [end[0] - start[0], end[1] - start[1]];
                let length = dot(along, along);
                if length == 0.0 {
                    return [0.0; 4];
                }
                line.at(dot([at[0] - start[0], at[1] - start[1]], along) / length)
            }
            Self::Radial {
                start,
                start_radius,
                end,
                end_radius,
                line,
            } => radial(*start, *start_radius, *end, *end_radius, at)
                .map_or([0.0; 4], |offset| line.at(offset)),
            Self::Sweep {
                center,
                start_angle,
                end_angle,
                line,
            } => {
                let sweep = end_angle - start_angle;
                if sweep == 0.0 {
                    return [0.0; 4];
                }
                let mut angle = libm::atan2f(at[1] - center[1], at[0] - center[0])
                    * (180.0 / std::f32::consts::PI);
                if angle < 0.0 {
                    angle += 360.0;
                }
                line.at((angle - start_angle) / sweep)
            }
        }
    }
}

/// Two-point conical gradient offset at `at`: the largest `t` whose interpolated circle (with
/// non-negative radius) passes through it.
fn radial(
    start: [f32; 2],
    start_radius: f32,
    end: [f32; 2],
    end_radius: f32,
    at: [f32; 2],
) -> Option<f32> {
    let centres = [end[0] - start[0], end[1] - start[1]];
    let from = [at[0] - start[0], at[1] - start[1]];
    let grows = end_radius - start_radius;
    let a = dot(centres, centres) - grows * grows;
    let b = dot(from, centres) + start_radius * grows;
    let c = dot(from, from) - start_radius * start_radius;
    let radius = |offset: f32| start_radius + offset * grows;
    if a == 0.0 {
        if b == 0.0 {
            return None;
        }
        let offset = c / (2.0 * b);
        return (radius(offset) >= 0.0).then_some(offset);
    }
    let discriminant = b * b - a * c;
    if discriminant < 0.0 {
        return None;
    }
    let root = discriminant.sqrt();
    let (first, second) = ((b + root) / a, (b - root) / a);
    let (larger, smaller) = if first >= second {
        (first, second)
    } else {
        (second, first)
    };
    [larger, smaller]
        .into_iter()
        .find(|&offset| radius(offset) >= 0.0)
}

impl ColorLine {
    fn of(
        stops: impl Iterator<Item = ttf_parser::colr::ColorStop>,
        extend: GradientExtend,
    ) -> Self {
        let mut stops = stops
            .map(|stop| (stop.stop_offset, premultiply(stop.color)))
            .collect::<Vec<_>>();
        // Stable sort keeps equal-offset stops in table order, giving a hard edge.
        stops.sort_by(|left, right| left.0.total_cmp(&right.0));
        Self { stops, extend }
    }

    /// Color at `offset`, interpolated premultiplied.
    fn at(&self, offset: f32) -> Color {
        let (Some(first), Some(last)) = (self.stops.first(), self.stops.last()) else {
            return [0.0; 4];
        };
        let span = last.0 - first.0;
        let offset = if span > 0.0 {
            let along = (offset - first.0) / span;
            if !along.is_finite() {
                return self.at_non_finite(along, first.1, last.1);
            }
            let along = match self.extend {
                GradientExtend::Pad => along.clamp(0.0, 1.0),
                GradientExtend::Repeat => along - along.floor(),
                GradientExtend::Reflect => {
                    let turn = along - 2.0 * (along * 0.5).floor();
                    if turn > 1.0 { 2.0 - turn } else { turn }
                }
            };
            first.0 + along * span
        } else if offset.is_finite() {
            offset
        } else {
            return self.at_non_finite(offset, first.1, last.1);
        };
        if offset <= first.0 {
            return first.1;
        }
        let after = self.stops.partition_point(|stop| stop.0 <= offset);
        let Some(&(to, to_color)) = self.stops.get(after) else {
            return last.1;
        };
        let Some(&(from, from_color)) =
            after.checked_sub(1).and_then(|index| self.stops.get(index))
        else {
            return first.1;
        };
        let weight = (offset - from) / (to - from);
        std::array::from_fn(|channel| {
            from_color[channel] + (to_color[channel] - from_color[channel]) * weight
        })
    }

    fn at_non_finite(&self, position: f32, first: Color, last: Color) -> Color {
        match self.extend {
            GradientExtend::Pad if position > 0.0 => last,
            GradientExtend::Pad if position < 0.0 => first,
            _ => [0.0; 4],
        }
    }
}

/// A CBDT or sbix glyph image, premultiplied, placed in font units.
pub(super) struct Bitmap {
    width: usize,
    height: usize,
    pixels: Vec<Color>,
    /// `[x_min, y_min, x_max, y_max]` in font units.
    bounds: [f32; 4],
}

impl Bitmap {
    /// The bitmap for `glyph` from the smallest strike at or above `font_size` (else the
    /// largest). PNG or BGRA only.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub(super) fn of(face: &ttf_parser::Face<'_>, glyph: u16, font_size: f32) -> Option<Self> {
        let tables = face.tables();
        if tables.cbdt.is_none() && tables.sbix.is_none() {
            return None;
        }
        let pixels_per_em = font_size.ceil().clamp(1.0, f32::from(u16::MAX)) as u16;
        let image = face.glyph_raster_image(GlyphId(glyph), pixels_per_em)?;
        if image.pixels_per_em == 0 {
            return None;
        }
        let (width, height, pixels) = match image.format {
            RasterImageFormat::PNG => decode_png(image.data)?,
            RasterImageFormat::BitmapPremulBgra32 => {
                let (width, height) = (usize::from(image.width), usize::from(image.height));
                let pixels = image
                    .data
                    .get(..width * height * 4)?
                    .as_chunks::<4>()
                    .0
                    .iter()
                    // Premultiplied already.
                    .map(|&[blue, green, red, alpha]| {
                        [red, green, blue, alpha].map(|value| f32::from(value) / 255.0)
                    })
                    .collect();
                (width, height, pixels)
            }
            _ => return None,
        };
        if width == 0 || height == 0 {
            return None;
        }
        // Use the image's own size; the table's metrics may disagree.
        let units = f32::from(face.units_per_em()) / f32::from(image.pixels_per_em);
        let (x, y) = (f32::from(image.x), f32::from(image.y));
        Some(Self {
            width,
            height,
            pixels,
            bounds: [
                x * units,
                y * units,
                (x + width as f32) * units,
                (y + height as f32) * units,
            ],
        })
    }

    /// `[x_min, y_min, x_max, y_max]` in font units.
    pub(super) fn bounds(&self) -> [f32; 4] {
        self.bounds
    }

    /// Bounds of the non-transparent pixels in font units; strikes are often padded.
    #[allow(clippy::cast_precision_loss)]
    pub(super) fn ink_bounds(&self) -> Option<[f32; 4]> {
        let (mut left, mut top, mut right, mut bottom) = (usize::MAX, usize::MAX, 0, 0);
        for (index, pixel) in self.pixels.iter().enumerate() {
            if pixel[3] > 0.0 {
                let (x, y) = (index % self.width, index / self.width);
                (left, top) = (left.min(x), top.min(y));
                (right, bottom) = (right.max(x + 1), bottom.max(y + 1));
            }
        }
        if left > right {
            return None;
        }
        // Image rows run top down; font units up.
        let [x_min, y_min, x_max, y_max] = self.bounds;
        let across = (x_max - x_min) / self.width as f32;
        let down = (y_max - y_min) / self.height as f32;
        Some([
            x_min + left as f32 * across,
            y_max - bottom as f32 * down,
            x_min + right as f32 * across,
            y_max - top as f32 * down,
        ])
    }

    pub(super) fn charge(&self, work: &mut Work, pixels: PixelBox) -> Result<(), TextRasterError> {
        let side =
            |from: i64, to: i64, image: usize| u64::try_from(to - from).unwrap_or(0) + image as u64;
        work.charge(
            side(pixels.left, pixels.right, self.width)
                .saturating_mul(side(pixels.top, pixels.bottom, self.height))
                .saturating_mul(work::BITMAP_PIXEL),
        )
    }

    /// Draws over `pixels` as premultiplied RGBA8. Each pixel averages the image over a
    /// footprint at least one image pixel wide, so downscaling averages and upscaling interpolates.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub(super) fn draw(&self, origin: [f32; 2], scale: f32, pixels: PixelBox) -> Vec<u8> {
        let place = Place::of(origin, scale, pixels);
        let [x_min, y_min, x_max, y_max] = self.bounds;
        // Layout pixels per image pixel.
        let step = [
            (x_max - x_min) * scale / self.width as f32,
            (y_max - y_min) * scale / self.height as f32,
        ];
        let image_left = origin[0] + x_min * scale;
        let image_top = origin[1] - y_max * scale;
        let columns = taps(place.width, place.left - image_left, step[0], self.width);
        let rows = taps(place.height, place.top - image_top, step[1], self.height);
        let mut rgba8 = vec![0_u8; place.width * place.height * 4];
        for (y, (first_row, row_weights)) in rows.iter().enumerate() {
            for (x, (first_column, column_weights)) in columns.iter().enumerate() {
                let mut sum = [0.0_f32; 4];
                for (row, row_weight) in row_weights.iter().enumerate() {
                    let line = (first_row + row) * self.width;
                    for (column, column_weight) in column_weights.iter().enumerate() {
                        let weight = row_weight * column_weight;
                        let pixel = self.pixels[line + first_column + column];
                        for (total, channel) in sum.iter_mut().zip(pixel) {
                            *total += channel * weight;
                        }
                    }
                }
                let out = &mut rgba8[(y * place.width + x) * 4..][..4];
                for (byte, channel) in out.iter_mut().zip(sum) {
                    *byte = (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            }
        }
        rgba8
    }
}

/// For each output pixel along an axis, the first image pixel its footprint covers and the
/// weight of each covered image pixel. Image pixels past `length` count as transparent.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn taps(count: usize, offset: f32, step: f32, length: usize) -> Vec<(usize, Vec<f32>)> {
    let half = (0.5 / step).max(0.5);
    (0..count)
        .map(|index| {
            let centre = (offset + index as f32 + 0.5) / step;
            let (low, high) = (centre - half, centre + half);
            let first = low.floor().max(0.0) as usize;
            let last = (high.ceil().max(0.0) as usize).min(length);
            let weights = (first..last)
                .map(|pixel| {
                    let pixel = pixel as f32;
                    ((high.min(pixel + 1.0) - low.max(pixel)).max(0.0)) / (2.0 * half)
                })
                .collect::<Vec<_>>();
            (first.min(last), weights)
        })
        .collect()
}

fn decode_png(data: &[u8]) -> Option<(usize, usize, Vec<Color>)> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if u64::from(info.width) * u64::from(info.height) > MAX_STRIKE_PIXELS {
        return None;
    }
    let mut buffer = vec![0_u8; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buffer).ok()?;
    let (width, height) = (
        usize::try_from(frame.width).ok()?,
        usize::try_from(frame.height).ok()?,
    );
    let channels = match frame.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return None,
    };
    let pixels = buffer
        .get(..width * height * channels)?
        .chunks_exact(channels)
        .map(|pixel| {
            let [red, green, blue, alpha] = match *pixel {
                [gray] => [gray, gray, gray, 255],
                [gray, alpha] => [gray, gray, gray, alpha],
                [red, green, blue] => [red, green, blue, 255],
                [red, green, blue, alpha] => [red, green, blue, alpha],
                _ => [0; 4],
            };
            premultiply(RgbaColor::new(red, green, blue, alpha))
        })
        .collect();
    Some((width, height, pixels))
}

fn premultiply(color: RgbaColor) -> Color {
    let alpha = f32::from(color.alpha) / 255.0;
    [
        f32::from(color.red) / 255.0 * alpha,
        f32::from(color.green) / 255.0 * alpha,
        f32::from(color.blue) / 255.0 * alpha,
        alpha,
    ]
}

fn corners([x_min, y_min, x_max, y_max]: [f32; 4]) -> [[f32; 2]; 4] {
    [
        [x_min, y_min],
        [x_max, y_min],
        [x_min, y_max],
        [x_max, y_max],
    ]
}

fn dot(left: [f32; 2], right: [f32; 2]) -> f32 {
    left[0] * right[0] + left[1] * right[1]
}

fn apply(transform: Transform, [x, y]: [f32; 2]) -> [f32; 2] {
    [
        transform.a * x + transform.c * y + transform.e,
        transform.b * x + transform.d * y + transform.f,
    ]
}

/// Skia's `SkMatrix::invert` takes a determinant within `SK_ScalarNearlyZero` cubed as singular.
const NEARLY_SINGULAR: f32 = (1.0 / 4096.0) * (1.0 / 4096.0) * (1.0 / 4096.0);

fn invert(transform: Transform) -> Option<Transform> {
    let Transform { a, b, c, d, e, f } = transform;
    let determinant = a * d - b * c;
    if !determinant.is_finite() || determinant.abs() <= NEARLY_SINGULAR {
        return None;
    }
    let inverse = Transform {
        a: d / determinant,
        b: -b / determinant,
        c: -c / determinant,
        d: a / determinant,
        e: (c * f - d * e) / determinant,
        f: (b * e - a * f) / determinant,
    };
    [
        inverse.a, inverse.b, inverse.c, inverse.d, inverse.e, inverse.f,
    ]
    .iter()
    .all(|value| value.is_finite())
    .then_some(inverse)
}

/// Porter-Duff and W3C Compositing and Blending modes, premultiplied.
fn composite(mode: CompositeMode, source: Color, backdrop: Color) -> Color {
    let (source_alpha, backdrop_alpha) = (source[3], backdrop[3]);
    let porter_duff = |from_source: f32, from_backdrop: f32| -> Color {
        std::array::from_fn(|channel| {
            source[channel] * from_source + backdrop[channel] * from_backdrop
        })
    };
    match mode {
        CompositeMode::Clear => [0.0; 4],
        CompositeMode::Source => source,
        CompositeMode::Destination => backdrop,
        CompositeMode::SourceOver => porter_duff(1.0, 1.0 - source_alpha),
        CompositeMode::DestinationOver => porter_duff(1.0 - backdrop_alpha, 1.0),
        CompositeMode::SourceIn => porter_duff(backdrop_alpha, 0.0),
        CompositeMode::DestinationIn => porter_duff(0.0, source_alpha),
        CompositeMode::SourceOut => porter_duff(1.0 - backdrop_alpha, 0.0),
        CompositeMode::DestinationOut => porter_duff(0.0, 1.0 - source_alpha),
        CompositeMode::SourceAtop => porter_duff(backdrop_alpha, 1.0 - source_alpha),
        CompositeMode::DestinationAtop => porter_duff(1.0 - backdrop_alpha, source_alpha),
        CompositeMode::Xor => porter_duff(1.0 - backdrop_alpha, 1.0 - source_alpha),
        CompositeMode::Plus => {
            std::array::from_fn(|channel| (source[channel] + backdrop[channel]).min(1.0))
        }
        _ => blend(mode, source, backdrop),
    }
}

fn blend(mode: CompositeMode, source: Color, backdrop: Color) -> Color {
    let (source_alpha, backdrop_alpha) = (source[3], backdrop[3]);
    let straight = |color: Color| -> [f32; 3] {
        if color[3] > 0.0 {
            std::array::from_fn(|channel| color[channel] / color[3])
        } else {
            [0.0; 3]
        }
    };
    let (top, bottom) = (straight(source), straight(backdrop));
    let mixed = match mode {
        CompositeMode::Hue => {
            set_luminosity(set_saturation(top, saturation(bottom)), luminosity(bottom))
        }
        CompositeMode::Saturation => {
            set_luminosity(set_saturation(bottom, saturation(top)), luminosity(bottom))
        }
        CompositeMode::Color => set_luminosity(top, luminosity(bottom)),
        CompositeMode::Luminosity => set_luminosity(bottom, luminosity(top)),
        _ => std::array::from_fn(|channel| separable(mode, bottom[channel], top[channel])),
    };
    let mut out = [0.0; 4];
    for channel in 0..3 {
        out[channel] = source[channel] * (1.0 - backdrop_alpha)
            + backdrop[channel] * (1.0 - source_alpha)
            + source_alpha * backdrop_alpha * mixed[channel];
    }
    out[3] = source_alpha + backdrop_alpha - source_alpha * backdrop_alpha;
    out
}

fn separable(mode: CompositeMode, backdrop: f32, source: f32) -> f32 {
    match mode {
        CompositeMode::Multiply => backdrop * source,
        CompositeMode::Screen => screen(backdrop, source),
        CompositeMode::Overlay => hard_light(source, backdrop),
        CompositeMode::Darken => backdrop.min(source),
        CompositeMode::Lighten => backdrop.max(source),
        CompositeMode::ColorDodge => {
            if backdrop <= 0.0 {
                0.0
            } else if source >= 1.0 {
                1.0
            } else {
                (backdrop / (1.0 - source)).min(1.0)
            }
        }
        CompositeMode::ColorBurn => {
            if backdrop >= 1.0 {
                1.0
            } else if source <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - backdrop) / source).min(1.0)
            }
        }
        CompositeMode::HardLight => hard_light(backdrop, source),
        CompositeMode::SoftLight => {
            if source <= 0.5 {
                backdrop - (1.0 - 2.0 * source) * backdrop * (1.0 - backdrop)
            } else {
                let lifted = if backdrop <= 0.25 {
                    ((16.0 * backdrop - 12.0) * backdrop + 4.0) * backdrop
                } else {
                    backdrop.sqrt()
                };
                backdrop + (2.0 * source - 1.0) * (lifted - backdrop)
            }
        }
        CompositeMode::Difference => (backdrop - source).abs(),
        CompositeMode::Exclusion => backdrop + source - 2.0 * backdrop * source,
        _ => source,
    }
}

fn screen(backdrop: f32, source: f32) -> f32 {
    backdrop + source - backdrop * source
}

fn hard_light(backdrop: f32, source: f32) -> f32 {
    if source <= 0.5 {
        backdrop * 2.0 * source
    } else {
        screen(backdrop, 2.0 * source - 1.0)
    }
}

fn luminosity(color: [f32; 3]) -> f32 {
    0.3 * color[0] + 0.59 * color[1] + 0.11 * color[2]
}

/// Shifts to `luminosity_wanted`, then clips back into gamut preserving hue.
fn set_luminosity(color: [f32; 3], luminosity_wanted: f32) -> [f32; 3] {
    let shift = luminosity_wanted - luminosity(color);
    let color = color.map(|channel| channel + shift);
    let level = luminosity(color);
    let lowest = color[0].min(color[1]).min(color[2]);
    let highest = color[0].max(color[1]).max(color[2]);
    let mut color = color;
    if lowest < 0.0 {
        color = color.map(|channel| level + (channel - level) * level / (level - lowest));
    }
    if highest > 1.0 {
        color = color.map(|channel| level + (channel - level) * (1.0 - level) / (highest - level));
    }
    color
}

fn saturation(color: [f32; 3]) -> f32 {
    color[0].max(color[1]).max(color[2]) - color[0].min(color[1]).min(color[2])
}

fn set_saturation(color: [f32; 3], saturation_wanted: f32) -> [f32; 3] {
    let mut order = [0, 1, 2];
    order.sort_by(|&left, &right| color[left].total_cmp(&color[right]));
    let [low, middle, high] = order;
    let mut out = [0.0; 3];
    let range = color[high] - color[low];
    if range > 0.0 {
        out[middle] = (color[middle] - color[low]) * saturation_wanted / range;
        out[high] = saturation_wanted;
    }
    out
}

#[cfg(test)]
#[path = "color_tests.rs"]
mod tests;
