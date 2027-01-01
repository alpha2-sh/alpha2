//! The CPU renderer on whole export frames, re-presenting sources every frame as an export does.
//!
//! `CPU_FRAME_CASE` lists cases (default `grid`: four 1080p I420 sources at half scale in
//! quadrants and four text-sized labels); `all` runs every case. Prints one `cpu_frame` line per
//! case and thread count with wall and process CPU time per frame (`cpu_ms=n/a` where
//! unsupported) and the renderer's time per stage; not gated. Thread counts default to 1, 4,
//! half and all cores unless `CPU_FRAME_THREADS` lists others. `CPU_FRAME_ISOLATED=1` presents the
//! sources once and does not pack, so a frame is the case's graph alone; at one thread its CPU time
//! excludes other processes.

use std::hash::{Hash as _, Hasher as _};
use std::sync::Arc;
use std::time::Instant;

use alpha2_geometry::kurbo::{Affine, Point, Vec2};
use alpha2_geometry::{
    CanvasSize, DashBudget, EvaluatedGeometry, EvaluatedItem, EvaluatedTransform, VectorOp,
    VectorScene, build_scene, build_scene_in, place_ops,
};
use alpha2_media::{
    BitDepth, Chroma, ChromaLocation, ColorMatrix, ColorMetadata, ColorPrimaries, ColorRange,
    DynamicRange, Orientation, PixelLayout, PlaneLayout, Rotation, TransferFunction, VideoCodec,
    YuvEncoding, YuvFormat,
};
use alpha2_model::{FillRule, LineCap, LineJoin, Paint, Rgba};
use alpha2_render::{
    BlendMode, ColorPolicy, CpuImage, CpuRenderStats, CpuRenderer, CpuSource, EffectId,
    EffectInputs, EffectParams, EffectResources, EffectRuntime, GAUSSIAN_BLUR_ID, GraphLayer,
    LayerTransform, ParamValue, PlaneTarget, RenderGraph, RenderNodeId, RenderSize, SourceAlpha,
    SourcePlane, SourcePresentation, SourceView, Yuv420pTargets, YuvFrame, YuvPlanes,
    hdr::HdrToneMap,
};

const FRAMES: u32 = 20;

fn frames() -> u32 {
    std::env::var("CPU_FRAME_COUNT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(FRAMES)
}

fn size(width: u32, height: u32) -> RenderSize {
    RenderSize::new(width, height).expect("size")
}

#[derive(Debug)]
struct Planes {
    format: YuvFormat,
    data: Vec<(Vec<u8>, u32)>,
    alpha: Option<(Vec<u8>, u32)>,
    size: RenderSize,
    color: ColorMetadata,
}

impl YuvPlanes for Planes {
    fn frame(&self) -> YuvFrame<'_> {
        fn plane((bytes, stride): &(Vec<u8>, u32)) -> SourcePlane<'_> {
            SourcePlane {
                bytes,
                stride: *stride,
            }
        }
        YuvFrame {
            format: self.format,
            planes: [
                plane(&self.data[0]),
                plane(&self.data[1]),
                self.data.get(2).map_or(
                    SourcePlane {
                        bytes: &[],
                        stride: 0,
                    },
                    plane,
                ),
            ],
            alpha_plane: self.alpha.as_ref().map(plane),
            size: self.size,
            alpha: 1.0,
            color: Some(self.color),
        }
    }
}

/// Ramps with noise: 8-bit codes, or 10-bit codes in little-endian words (high-aligned when the
/// format says so).
fn noise(count: usize, format: YuvFormat, state: &mut u32) -> Vec<u8> {
    let wide = format.bytes_per_sample() == 2;
    let mut bytes = Vec::with_capacity(count * if wide { 2 } else { 1 });
    for index in 0..count {
        *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        #[allow(clippy::cast_possible_truncation)]
        let code = ((index % 251) as u8).wrapping_add((*state >> 28) as u8);
        if wide {
            let code = (u16::from(code) << 2) | u16::from(code >> 6);
            let code = if format.msb_aligned { code << 6 } else { code };
            bytes.extend_from_slice(&code.to_le_bytes());
        } else {
            bytes.push(code);
        }
    }
    bytes
}

fn planes(format: YuvFormat, size: RenderSize, color: ColorMetadata, seed: u32) -> Arc<Planes> {
    let mut state = seed;
    let bytes = format.bytes_per_sample() as usize;
    let (width, height) = (size.width as usize, size.height as usize);
    let (chroma_width, chroma_height) = format.chroma_size(size.width, size.height);
    let (chroma_width, chroma_height) = (chroma_width as usize, chroma_height as usize);
    let stride = |width: usize| u32::try_from(width * bytes).expect("stride");
    let mut planes = vec![(noise(width * height, format, &mut state), stride(width))];
    if format.interleaved_chroma {
        planes.push((
            noise(chroma_width * chroma_height * 2, format, &mut state),
            stride(chroma_width * 2),
        ));
    } else {
        for _ in 0..2 {
            planes.push((
                noise(chroma_width * chroma_height, format, &mut state),
                stride(chroma_width),
            ));
        }
    }
    let alpha = format.alpha.then(|| (overlay_alpha(size), stride(width)));
    Arc::new(Planes {
        format,
        data: planes,
        alpha,
        size,
        color,
    })
}

/// An 8-bit alpha plane opaque in a centred box of a fifth of the frame, with 16-pixel soft
/// edges, and transparent elsewhere.
fn overlay_alpha(size: RenderSize) -> Vec<u8> {
    let (width, height) = (f64::from(size.width), f64::from(size.height));
    let (half_width, half_height) = (width * 0.25, height * 0.2);
    let mut alpha = Vec::with_capacity(size.width as usize * size.height as usize);
    for y in 0..size.height {
        for x in 0..size.width {
            let dx = (f64::from(x) + 0.5 - width / 2.0).abs() - half_width;
            let dy = (f64::from(y) + 0.5 - height / 2.0).abs() - half_height;
            let outside = dx.max(dy);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            alpha.push(((0.5 - outside / 16.0).clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }
    alpha
}

fn bt2020(transfer: TransferFunction) -> ColorMetadata {
    ColorMetadata {
        primaries: ColorPrimaries::Bt2020,
        transfer,
        matrix: ColorMatrix::Bt2020Ncl,
        range: ColorRange::Limited,
        dynamic_range: if matches!(transfer, TransferFunction::Pq | TransferFunction::Hlg) {
            DynamicRange::Hdr
        } else {
            DynamicRange::Sdr
        },
    }
}

fn default_threads() -> Vec<usize> {
    let available = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let mut threads = vec![1, 4, (available / 2).max(1), available];
    threads.sort_unstable();
    threads.dedup();
    threads
}

fn whole(source: RenderNodeId, opacity: f32, rotation_degrees: f32) -> GraphLayer {
    GraphLayer {
        source,
        visual: LayerTransform {
            position: [0.5, 0.5],
            anchor: [0.5, 0.5],
            scale: [1.0, 1.0],
            rotation_degrees,
            opacity,
        },
        blend_mode: BlendMode::Normal,
    }
}

fn black() -> alpha2_render::Color {
    alpha2_render::Color::rgba(0.0, 0.0, 0.0, 1.0)
}

fn over_black(graph: &mut RenderGraph<'_>, layers: Vec<GraphLayer>) -> RenderNodeId {
    graph
        .add_composite_over(layers, black())
        .expect("composite")
}

/// 300 stroked ellipses on a 1080p canvas; `moved` shifts the first one.
fn shapes(moved: f64) -> Arc<VectorScene> {
    let items = (0..300_u32)
        .map(|index| {
            let (column, row) = (f64::from(index % 20), f64::from(index / 20));
            let shift = if index == 0 { moved } else { 0.0 };
            EvaluatedItem::Group {
                items: Arc::from(vec![
                    EvaluatedItem::Geometry(EvaluatedGeometry::Ellipse {
                        center: Point::new(0.025 + column * 0.05 + shift, 0.033 + row * 0.066),
                        size: Vec2::new(0.04, 0.05),
                        rotation_degrees: f64::from(index * 7),
                    }),
                    EvaluatedItem::Stroke {
                        paint: Paint::Solid {
                            color: Rgba::new(0.9, 0.6, 0.2, 1.0),
                        },
                        width: 0.004,
                        opacity: 0.9,
                        join: LineJoin::Round,
                        miter_limit: 4.0,
                        cap: LineCap::Round,
                        dash: Vec::new(),
                        dash_offset: 0.0,
                    },
                ]),
                transform: EvaluatedTransform::default(),
            }
        })
        .collect::<Vec<_>>();
    Arc::new(build_scene(&items, CanvasSize::new(1_920, 1_080)))
}

fn credits() -> Vec<VectorOp> {
    let rows = (0..240_u32)
        .map(|index| EvaluatedItem::Group {
            items: Arc::from(vec![
                EvaluatedItem::Geometry(EvaluatedGeometry::Rectangle {
                    center: Point::new(0.5, 0.05 + f64::from(index) * 0.1),
                    size: Vec2::new(0.6, 0.08),
                    corner_radius: 0.02,
                    rotation_degrees: 0.0,
                }),
                EvaluatedItem::Fill {
                    paint: Paint::Solid {
                        color: Rgba::new(0.2, 0.6, 0.9, 0.9),
                    },
                    rule: FillRule::Nonzero,
                    opacity: 1.0,
                },
            ]),
            transform: EvaluatedTransform::default(),
        })
        .collect::<Vec<_>>();
    build_scene_in(
        &rows,
        CanvasSize::new(1_920, 1_080),
        Vec2::ZERO,
        None,
        &mut DashBudget::default(),
        &|| false,
    )
    .expect("never stopped")
}

fn scrolled_credits(frame: u32) -> Arc<VectorScene> {
    static OPS: std::sync::OnceLock<Vec<VectorOp>> = std::sync::OnceLock::new();
    let ops = OPS.get_or_init(credits).clone();
    let at = Affine::translate((0.0, -7.3 * f64::from(frame)));
    let ops = place_ops(ops, at, CanvasSize::new(1_920, 1_080));
    Arc::new(VectorScene::new(ops, 1_920, 1_080))
}

type GraphFn = fn(&mut RenderGraph<'_>, &[RenderNodeId], u32) -> RenderNodeId;

/// What a case draws each frame.
struct Case {
    output: RenderSize,
    yuv: Vec<Arc<Planes>>,
    presentations: Vec<SourcePresentation>,
    policy: ColorPolicy,
    rgba: Option<(Arc<Vec<u8>>, RenderSize)>,
    label: Option<Arc<CpuImage>>,
    graph: GraphFn,
    pack422: bool,
}

impl Case {
    fn yuv(output: RenderSize, sources: Vec<Arc<Planes>>) -> Self {
        let presentations = sources
            .iter()
            .map(|planes| SourcePresentation {
                output_size: output,
                canvas: output,
                ..SourcePresentation::identity(planes.size)
            })
            .collect();
        Self {
            output,
            yuv: sources,
            presentations,
            policy: ColorPolicy::RejectHdr,
            rgba: None,
            label: None,
            graph: |graph, sources, _| over_black(graph, vec![whole(sources[0], 1.0, 0.0)]),
            pack422: false,
        }
    }

    fn with_graph(mut self, graph: GraphFn) -> Self {
        self.graph = graph;
        self
    }
}

fn effect(
    graph: &mut RenderGraph<'_>,
    source: RenderNodeId,
    id: &'static str,
    params: EffectParams<'static>,
) -> RenderNodeId {
    graph
        .add_effect(
            EffectId::from_static(id, 1),
            source,
            params,
            EffectRuntime {
                ratio: 16.0 / 9.0,
                ..EffectRuntime::default()
            },
        )
        .expect("effect")
}

fn grid(graph: &mut RenderGraph<'_>, sources: &[RenderNodeId], _: u32) -> RenderNodeId {
    // `CPU_FRAME_LAYER_SCALE=0.01` leaves the presentation and the pack alone.
    let scale = std::env::var("CPU_FRAME_LAYER_SCALE")
        .ok()
        .and_then(|value| value.parse::<f32>().ok())
        .unwrap_or(0.5);
    let layers = sources
        .iter()
        .enumerate()
        .map(|(index, source)| {
            #[allow(clippy::cast_precision_loss)]
            let (column, row) = ((index % 2) as f32, (index % 4 / 2) as f32);
            GraphLayer {
                source: *source,
                visual: if index < 4 {
                    LayerTransform {
                        position: [0.25 + 0.5 * column, 0.25 + 0.5 * row],
                        anchor: [0.5, 0.5],
                        scale: [scale, scale],
                        rotation_degrees: 0.0,
                        opacity: 1.0,
                    }
                } else {
                    LayerTransform {
                        position: [0.02 + 0.5 * column, 0.03 + 0.5 * row],
                        anchor: [0.0, 0.0],
                        scale: [260.0 / 1_920.0, 64.0 / 1_080.0],
                        rotation_degrees: 0.0,
                        opacity: 1.0,
                    }
                },
                blend_mode: BlendMode::Normal,
            }
        })
        .collect();
    over_black(graph, layers)
}

fn timed(
    graph: &mut RenderGraph<'_>,
    source: RenderNodeId,
    id: &'static str,
    params: EffectParams<'static>,
) -> RenderNodeId {
    graph
        .add_effect(
            EffectId::from_static(id, 1),
            source,
            params,
            EffectRuntime {
                time: alpha2_time::MediaTime::from_ticks(150_000),
                ratio: 16.0 / 9.0,
                ..EffectRuntime::default()
            },
        )
        .expect("effect")
}

fn outline(graph: &mut RenderGraph<'_>, source: RenderNodeId, width: f32) -> RenderNodeId {
    let params = EffectParams::new().with("width", ParamValue::Float(width));
    timed(graph, source, "alpha2.effect.outline", params)
}

fn crossing(
    graph: &mut RenderGraph<'_>,
    sources: &[RenderNodeId],
    id: &'static str,
    progress: f32,
) -> RenderNodeId {
    graph
        .add_transition(
            EffectId::from_static(id, 1),
            sources[0],
            sources[1],
            EffectParams::new(),
            EffectRuntime {
                progress,
                ratio: 16.0 / 9.0,
                ..EffectRuntime::default()
            },
        )
        .expect("transition")
}

fn placed(
    graph: &mut RenderGraph<'_>,
    source: RenderNodeId,
    pixels: [f32; 2],
    position: [f32; 2],
) -> RenderNodeId {
    graph
        .add_composite(vec![GraphLayer {
            source,
            visual: LayerTransform {
                position,
                anchor: [0.5, 0.5],
                scale: [pixels[0] / 1_920.0, pixels[1] / 1_080.0],
                rotation_degrees: 0.0,
                opacity: 1.0,
            },
            blend_mode: BlendMode::Normal,
        }])
        .expect("placed")
}

fn shadows(
    graph: &mut RenderGraph<'_>,
    source: RenderNodeId,
    index: u32,
    growth: f32,
) -> RenderNodeId {
    let layers = (0..5_u32)
        .map(|shape| {
            #[allow(clippy::cast_precision_loss)]
            let (side, x) = (
                700.0 + (index * 5 + shape) as f32 * growth,
                0.3 + 0.1 * shape as f32,
            );
            let content = placed(graph, source, [side, side], [x, 0.5]);
            let shadow = timed(
                graph,
                content,
                "alpha2.effect.drop-shadow",
                EffectParams::new(),
            );
            whole(shadow, 1.0, 0.0)
        })
        .collect();
    over_black(graph, layers)
}

fn hd() -> RenderSize {
    size(1_920, 1_080)
}

fn i420(seed: u32) -> Arc<Planes> {
    planes(YuvFormat::I420, hd(), ColorMetadata::EXPORT, seed)
}

fn one_clip() -> Case {
    Case::yuv(hd(), vec![i420(1)])
}

fn two_clips() -> Case {
    Case::yuv(hd(), vec![i420(1), i420(2)])
}

fn clip_over_clip() -> Case {
    two_clips().with_graph(|graph, sources, _| {
        over_black(
            graph,
            vec![whole(sources[0], 1.0, 0.0), whole(sources[1], 1.0, 0.0)],
        )
    })
}

fn label_case(width: u32, height: u32) -> Case {
    let mut case = Case::yuv(hd(), Vec::new());
    case.label = Some(Arc::new(
        CpuImage::from_premultiplied_rgba8(
            size(width, height),
            &[230_u8, 200, 60, 255].repeat((width * height) as usize),
        )
        .expect("label"),
    ));
    case
}

fn grid_case() -> Case {
    let mut case = Case::yuv(hd(), (1..=4).map(i420).collect()).with_graph(grid);
    case.label = Some(Arc::new(
        CpuImage::from_premultiplied_rgba8(
            size(260, 64),
            &[150_u8, 150, 150, 153].repeat(260 * 64),
        )
        .expect("label"),
    ));
    case
}

fn portrait() -> Case {
    let mut case = Case::yuv(size(1_080, 1_920), vec![i420(1)]);
    case.presentations[0].orientation = Orientation::rotated(Rotation::Deg90);
    case
}

fn minify() -> Case {
    let source = planes(
        YuvFormat::I420,
        size(3_840, 2_160),
        ColorMetadata::EXPORT,
        1,
    );
    Case::yuv(size(1_280, 720), vec![source])
}

fn rgba_still() -> Case {
    let still = size(4_000, 3_000);
    let mut state = 7;
    let pixels = noise(4_000 * 3_000 * 4, YuvFormat::I420, &mut state);
    let mut case = Case::yuv(hd(), Vec::new());
    case.rgba = Some((Arc::new(pixels), still));
    case.presentations = vec![SourcePresentation {
        output_size: hd(),
        canvas: hd(),
        ..SourcePresentation::identity(still)
    }];
    case
}

fn hdr(transfer: TransferFunction) -> Case {
    let source = planes(YuvFormat::P010, hd(), bt2020(transfer), 1);
    let mut case = Case::yuv(hd(), vec![source]);
    case.policy = ColorPolicy::ToneMapHdr(HdrToneMap::default());
    case
}

fn bt2020_sdr() -> Case {
    let color = bt2020(TransferFunction::Bt709);
    Case::yuv(hd(), vec![planes(YuvFormat::I420, hd(), color, 1)])
}

fn alpha_video() -> Arc<Planes> {
    planes(YuvFormat::I420.with_alpha(), hd(), ColorMetadata::EXPORT, 2)
}

fn yuva() -> Case {
    let mut case = clip_over_clip();
    case.yuv[1] = alpha_video();
    case
}

fn yuva_opaque() -> Case {
    let mut frame = Arc::into_inner(alpha_video()).expect("one owner");
    frame.alpha.as_mut().expect("alpha").0.fill(255);
    Case::yuv(hd(), vec![Arc::new(frame)])
}

fn blur_radius(graph: &mut RenderGraph<'_>, source: RenderNodeId, radius: f32) -> RenderNodeId {
    let radius = ParamValue::Float(radius);
    let params = EffectParams::new().with("radius", radius);
    effect(graph, source, GAUSSIAN_BLUR_ID, params)
}

fn blur_wide() -> Case {
    one_clip().with_graph(|graph, sources, _| {
        graph
            .add_gaussian_pixels(sources[0], 40.0, EffectRuntime::default())
            .expect("blur")
    })
}

fn blur_label() -> Case {
    label_case(300, 300).with_graph(|graph, sources, _| {
        let sticker = placed(graph, sources[0], [300.0, 300.0], [0.5, 0.5]);
        blur_radius(graph, sticker, 0.04)
    })
}

fn directional(graph: &mut RenderGraph<'_>, source: RenderNodeId, angle: f32) -> RenderNodeId {
    let params = EffectParams::new()
        .with("length", ParamValue::Float(0.05))
        .with("angle", ParamValue::Float(angle));
    timed(graph, source, "alpha2.effect.directional-blur", params)
}

fn opacity() -> Case {
    two_clips().with_graph(|graph, sources, _| {
        over_black(
            graph,
            vec![whole(sources[0], 1.0, 0.0), whole(sources[1], 0.5, 0.0)],
        )
    })
}

fn grade() -> Case {
    one_clip().with_graph(|graph, sources, _| {
        let params = EffectParams::new()
            .with("exposure", ParamValue::Float(0.3))
            .with("contrast", ParamValue::Float(1.2))
            .with("saturation", ParamValue::Float(1.1));
        effect(graph, sources[0], "alpha2.effect.color-controls", params)
    })
}

fn displacement_map() -> Case {
    two_clips().with_graph(|graph, sources, _| {
        graph
            .add_effect_with_inputs(
                EffectId::from_static("alpha2.effect.displacement-map", 1),
                sources[0],
                EffectInputs::new().with("map", sources[1]),
                EffectParams::new(),
                EffectResources::new(),
                EffectRuntime {
                    ratio: 16.0 / 9.0,
                    ..EffectRuntime::default()
                },
            )
            .expect("effect")
    })
}

fn hue() -> Case {
    one_clip().with_graph(|graph, sources, _| {
        let params = EffectParams::new()
            .with("hue", ParamValue::Float(40.0))
            .with("saturation", ParamValue::Float(0.3));
        effect(graph, sources[0], "alpha2.effect.hue-saturation", params)
    })
}

fn vector() -> Case {
    Case::yuv(hd(), Vec::new()).with_graph(|graph, _, _| {
        static SCENE: std::sync::OnceLock<Arc<VectorScene>> = std::sync::OnceLock::new();
        let shapes = graph.add_vector(Arc::clone(SCENE.get_or_init(|| shapes(0.0))));
        over_black(graph, vec![whole(shapes, 1.0, 0.0)])
    })
}

fn vector_moving() -> Case {
    Case::yuv(hd(), Vec::new()).with_graph(|graph, _, frame| {
        let shapes = graph.add_vector(shapes(f64::from(frame % 50) * 0.001));
        over_black(graph, vec![whole(shapes, 1.0, 0.0)])
    })
}

fn vector_scroll() -> Case {
    Case::yuv(hd(), Vec::new()).with_graph(|graph, _, frame| {
        let column = graph.add_vector(scrolled_credits(frame));
        over_black(graph, vec![whole(column, 1.0, 0.0)])
    })
}

fn pack422p10() -> Case {
    let mut case = one_clip();
    case.pack422 = true;
    case
}

macro_rules! full {
    ($id:literal) => {
        || {
            one_clip().with_graph(|graph, sources, _| {
                let id = concat!("alpha2.effect.", $id);
                timed(graph, sources[0], id, EffectParams::new())
            })
        }
    };
}

macro_rules! label {
    ($id:literal) => {
        || {
            label_case(400, 120).with_graph(|graph, sources, _| {
                let title = placed(graph, sources[0], [400.0, 120.0], [0.5, 0.5]);
                let id = concat!("alpha2.effect.", $id);
                timed(graph, title, id, EffectParams::new())
            })
        }
    };
}

macro_rules! cross {
    ($id:literal) => {
        cross!($id, 0.4)
    };
    ($id:literal, $progress:literal) => {
        || {
            two_clips().with_graph(|graph, sources, _| {
                let id = concat!("alpha2.transition.", $id);
                crossing(graph, sources, id, $progress)
            })
        }
    };
}

macro_rules! direction {
    ($angle:literal) => {
        || one_clip().with_graph(|graph, sources, _| directional(graph, sources[0], $angle))
    };
}

macro_rules! turned {
    ($angle:literal) => {
        || {
            one_clip().with_graph(|graph, sources, _| {
                over_black(graph, vec![whole(sources[0], 1.0, $angle)])
            })
        }
    };
}

type NamedCase = (&'static str, fn() -> Case);

const CASES: &[NamedCase] = &[
    ("grid", grid_case),
    ("clip", one_clip),
    ("stacked", clip_over_clip),
    ("portrait", portrait),
    ("minify", minify),
    ("rgba-still", rgba_still),
    ("hlg", || hdr(TransferFunction::Hlg)),
    ("pq", || hdr(TransferFunction::Pq)),
    ("bt2020-sdr", bt2020_sdr),
    ("yuva", yuva),
    ("yuva-opaque", yuva_opaque),
    ("blur", || {
        one_clip().with_graph(|graph, sources, _| blur_radius(graph, sources[0], 0.04))
    }),
    ("blur-wide", blur_wide),
    ("blur-label", blur_label),
    ("directional-0", direction!(0.0)),
    ("directional-30", direction!(30.0)),
    ("directional-90", direction!(90.0)),
    ("directional-180", direction!(180.0)),
    ("directional-270", direction!(270.0)),
    ("fade", cross!("fade", 0.5)),
    ("opacity", opacity),
    ("rotated", turned!(7.0)),
    ("rotated-180", turned!(180.0)),
    ("rotated-360", turned!(360.0)),
    ("glow", full!("glow")),
    ("glow-label", label!("glow")),
    ("glint", full!("glint")),
    ("glint-label", label!("glint")),
    ("shadow-label", label!("drop-shadow")),
    ("shadow-moving", || {
        label_case(800, 800)
            .with_graph(|graph, sources, index| shadows(graph, sources[0], index, 2.0))
    }),
    ("shadow-still", || {
        label_case(800, 800)
            .with_graph(|graph, sources, index| shadows(graph, sources[0], index, 0.0))
    }),
    ("lens-blur", full!("lens-blur")),
    ("surface-blur", full!("surface-blur")),
    ("outline", full!("outline")),
    ("outline-label", label!("outline")),
    ("outline-16px", || {
        one_clip().with_graph(|graph, sources, _| outline(graph, sources[0], 0.015))
    }),
    ("outline-widest", || {
        one_clip().with_graph(|graph, sources, _| outline(graph, sources[0], 0.03))
    }),
    ("outline-widest-label", || {
        label_case(400, 120).with_graph(|graph, sources, _| {
            let title = placed(graph, sources[0], [400.0, 120.0], [0.5, 0.5]);
            outline(graph, title, 0.03)
        })
    }),
    ("oil-paint", full!("oil-paint")),
    ("matte-choker", full!("matte-choker")),
    ("swirl", full!("swirl")),
    ("bulge", full!("bulge")),
    ("shake", full!("shake")),
    ("shake-label", label!("shake")),
    ("wave-warp", full!("wave-warp")),
    ("wave-warp-label", label!("wave-warp")),
    ("ripple", full!("ripple")),
    ("offset", full!("offset")),
    ("offset-label", label!("offset")),
    ("kaleidoscope", full!("kaleidoscope")),
    ("turbulent-displace", full!("turbulent-displace")),
    ("polar-coordinates", full!("polar-coordinates")),
    ("lens-distortion", full!("lens-distortion")),
    ("displacement-map", displacement_map),
    ("grade", grade),
    ("hue", hue),
    ("t-star-wipe", cross!("star-wipe")),
    ("t-undulating-burn-out", cross!("undulating-burn-out")),
    ("t-page-peel", cross!("page-peel")),
    ("t-polar-function", cross!("polar-function")),
    ("t-swap", cross!("swap")),
    ("t-cube", cross!("cube")),
    ("t-film-burn", cross!("film-burn")),
    ("t-hsv-fade", cross!("hsv-fade")),
    ("t-kaleidoscope", cross!("kaleidoscope")),
    ("t-power-kaleido", cross!("power-kaleido")),
    ("t-gradient-wipe", cross!("gradient-wipe")),
    ("t-shape-wipe", cross!("shape-wipe")),
    ("t-circle", cross!("circle")),
    ("t-multiply-blend", cross!("multiply-blend")),
    ("vector", vector),
    ("vector-moving", vector_moving),
    ("vector-scroll", vector_scroll),
    ("pack422p10", pack422p10),
];

fn case(name: &str) -> Case {
    let names = || CASES.iter().map(|(name, _)| *name).collect::<Vec<_>>();
    let (_, build) = CASES
        .iter()
        .find(|(case, _)| *case == name)
        .unwrap_or_else(|| panic!("unknown case {name}; cases: {}", names().join(",")));
    build()
}

/// Milliseconds per frame of each stage between two stats.
fn stages(before: CpuRenderStats, after: CpuRenderStats, frames: u32) -> String {
    let per = |before: u64, after: u64| {
        #[allow(clippy::cast_precision_loss)]
        let ms = after.saturating_sub(before) as f64 / 1_000.0 / f64::from(frames);
        format!("{ms:.1}")
    };
    format!(
        "present_ms={} kernel_ms={} composite_ms={} vector_ms={} pack_ms={}",
        per(before.present_micros, after.present_micros),
        per(before.kernel_micros, after.kernel_micros),
        per(before.composite_micros, after.composite_micros),
        per(before.vector_micros, after.vector_micros),
        per(before.pack_micros, after.pack_micros),
    )
}

fn present(renderer: &CpuRenderer, case: &Case) -> Vec<CpuSource> {
    let mut presented = case
        .yuv
        .iter()
        .zip(&case.presentations)
        .map(|(planes, presentation)| {
            renderer
                .present_yuv(
                    Arc::clone(planes) as Arc<dyn YuvPlanes>,
                    *presentation,
                    case.policy,
                )
                .expect("present")
                .0
        })
        .collect::<Vec<_>>();
    if let Some((pixels, size)) = &case.rgba {
        presented.push(
            renderer
                .present_rgba8(
                    Arc::clone(pixels) as Arc<dyn alpha2_render::RgbaPixels>,
                    *size,
                    0,
                    case.presentations[0],
                    SourceAlpha::Premultiplied,
                )
                .expect("present"),
        );
    }
    if let Some(label) = &case.label {
        presented.extend((0..4).map(|_| CpuSource::image(Arc::clone(label))));
    }
    presented
}

fn drawn<'a>(case: &Case, presented: &'a [CpuSource], index: u32) -> RenderGraph<'a> {
    let mut graph = RenderGraph::new(case.output);
    let sources = presented
        .iter()
        .map(|source| graph.add_source(SourceView::cpu(source)))
        .collect::<Vec<_>>();
    let node = (case.graph)(&mut graph, &sources, index);
    graph.set_output(node).expect("output");
    graph
}

#[allow(clippy::too_many_lines)]
fn run(name: &str, threads: usize) {
    let case = case(name);
    let output = case.output;
    let (width, height) = (output.width as usize, output.height as usize);
    let mut y = vec![0_u8; width * height];
    let mut u = vec![0_u8; width * height / 4];
    let mut v = vec![0_u8; width * height / 4];
    // 10-bit 4:2:2: two bytes per sample, chroma at half width and full height.
    let mut wide = [
        vec![0_u8; width * height * 2],
        vec![0_u8; width * height],
        vec![0_u8; width * height],
    ];
    let layout = PixelLayout {
        chroma: Chroma::Yuv422,
        bit_depth: BitDepth::Ten,
        alpha: false,
        planes: PlaneLayout::Planar,
    };
    let renderer = CpuRenderer::new(threads);
    let mut frame = |index: u32| {
        let presented = present(&renderer, &case);
        let graph = drawn(&case, &presented, index);
        if case.pack422 {
            let picture = renderer.execute_graph(&graph).expect("render");
            let [y, u, v] = &mut wide;
            renderer
                .pack_image(
                    &picture,
                    YuvEncoding::export(VideoCodec::ProRes),
                    layout,
                    &mut [
                        PlaneTarget::new(y, width * 2),
                        PlaneTarget::new(u, width),
                        PlaneTarget::new(v, width),
                    ],
                )
                .expect("pack");
            return;
        }
        renderer
            .render_graph_into_yuv420p(
                &graph,
                YuvEncoding::new(ColorMetadata::EXPORT, ChromaLocation::Left),
                &mut Yuv420pTargets {
                    y: PlaneTarget::new(&mut y, width),
                    u: PlaneTarget::new(&mut u, width / 2),
                    v: PlaneTarget::new(&mut v, width / 2),
                },
            )
            .expect("render");
    };
    frame(0);
    let frames = frames();
    let before = renderer.stats();
    let cpu_started = alpha2_os::process_cpu_time();
    let started = Instant::now();
    for index in 1..=frames {
        frame(index);
    }
    let wall = started.elapsed().as_secs_f64() * 1_000.0 / f64::from(frames);
    let cpu = match (cpu_started, alpha2_os::process_cpu_time()) {
        (Some(before), Some(after)) => format!(
            "{:.1}",
            after.saturating_sub(before).as_secs_f64() * 1_000.0 / f64::from(frames)
        ),
        _ => "n/a".to_owned(),
    };
    let after = renderer.stats();
    println!(
        "cpu_frame case={name} size={}x{} threads={threads} wall_ms={wall:.1} cpu_ms={cpu} {}",
        output.width,
        output.height,
        stages(before, after, frames)
    );
}

fn isolated(name: &str, threads: usize) {
    let case = case(name);
    let renderer = CpuRenderer::new(threads);
    let presented = present(&renderer, &case);
    let frames = frames();
    let mut spent = Vec::new();
    let mut hash = std::hash::DefaultHasher::new();
    let mut reused = 0;
    for index in 0..=frames {
        let graph = drawn(&case, &presented, index);
        let started = alpha2_os::thread_cpu_work();
        let picture = renderer.execute_graph(&graph).expect("render");
        let ended = alpha2_os::thread_cpu_work();
        if index == 0 {
            reused = renderer.stats().reused_frame_buffers;
            continue;
        }
        let work = started.zip(ended).map_or(0, |(from, to)| to - from);
        #[allow(clippy::cast_precision_loss)]
        spent.push(work as f64 / 1.0e6);
        picture.read_rgba8().hash(&mut hash);
    }
    spent.sort_by(f64::total_cmp);
    println!(
        "isolated case={name} threads={threads} caller_cpu_ms_min={:.2} caller_cpu_ms_median={:.2} \
         rgba8_hash={:016x} reused={} idle_mib={}",
        spent.first().copied().unwrap_or_default(),
        spent.get(spent.len() / 2).copied().unwrap_or_default(),
        hash.finish(),
        renderer.stats().reused_frame_buffers - reused,
        renderer.release_frame_buffers() >> 20,
    );
}

fn main() {
    let threads = std::env::var("CPU_FRAME_THREADS")
        .ok()
        .map_or_else(default_threads, |list| {
            list.split(',')
                .filter_map(|value| value.parse().ok())
                .collect::<Vec<usize>>()
        });
    let names = std::env::var("CPU_FRAME_CASE").unwrap_or_else(|_| "grid".to_owned());
    let names: Vec<&str> = if names == "all" {
        CASES.iter().map(|(name, _)| *name).collect()
    } else {
        names.split(',').collect()
    };
    for name in names {
        for &count in &threads {
            if std::env::var_os("CPU_FRAME_ISOLATED").is_some() {
                isolated(name, count);
            } else {
                run(name, count);
            }
        }
    }
}
