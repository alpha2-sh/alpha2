//! CPU source presentation against the GPU's: YCbCr and RGBA frames converted to canvas pictures.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use std::sync::Arc;

use alpha2_media::{
    ChromaLocation, ColorMatrix, ColorMetadata, ColorPrimaries, ColorRange, DynamicRange,
    Orientation, Rect, Rotation, TransferFunction, YuvFormat,
};

use super::cpu_parity::{Parity, Tolerance, assert_close};
use crate::{
    BlendMode, ColorPolicy, GraphLayer, LayerTransform, RenderGraph, RenderSize, SourceAlpha,
    SourcePlane, SourcePresentation, SourceView, YuvFrame, YuvPlanes,
};

#[derive(Debug)]
pub(super) struct OwnedPlanes {
    format: YuvFormat,
    planes: Vec<(Vec<u8>, u32)>,
    alpha: Option<(Vec<u8>, u32)>,
    size: RenderSize,
    color: ColorMetadata,
}

impl YuvPlanes for OwnedPlanes {
    fn frame(&self) -> YuvFrame<'_> {
        fn plane((bytes, stride): &(Vec<u8>, u32)) -> SourcePlane<'_> {
            SourcePlane {
                bytes,
                stride: *stride,
            }
        }
        let empty = SourcePlane {
            bytes: &[],
            stride: 0,
        };
        YuvFrame {
            format: self.format,
            planes: [
                plane(&self.planes[0]),
                plane(&self.planes[1]),
                self.planes.get(2).map_or(empty, plane),
            ],
            alpha_plane: self.alpha.as_ref().map(plane),
            size: self.size,
            alpha: 1.0,
            color: Some(self.color),
        }
    }
}

/// A frame of `format` whose planes hold smooth ramps and noise.
pub(super) fn frame(format: YuvFormat, size: RenderSize, color: ColorMetadata) -> OwnedPlanes {
    let bytes = format.bytes_per_sample() as usize;
    let maximum = (1_u32 << format.bit_depth) - 1;
    let shift = if format.msb_aligned {
        16 - u32::from(format.bit_depth)
    } else {
        0
    };
    let mut state = 0x9e37_79b9_u32;
    let mut make = |width: u32, height: u32, components: u32, phase: u32| {
        let stride = width * components * bytes as u32 + 8 * bytes as u32;
        let mut data = vec![0_u8; (stride * height) as usize];
        for y in 0..height {
            for x in 0..width {
                for component in 0..components {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let ramp =
                        (x + y * 2 + phase + component * 37) * maximum / (width + height * 2 + 80);
                    let value = if x % 7 == 3 {
                        (state >> 8) % (maximum + 1)
                    } else {
                        ramp
                    };
                    let offset =
                        (y * stride + (x * components + component) * bytes as u32) as usize;
                    if bytes == 1 {
                        data[offset] = value as u8;
                    } else {
                        data[offset..offset + 2]
                            .copy_from_slice(&((value << shift) as u16).to_le_bytes());
                    }
                }
            }
        }
        (data, stride)
    };
    let (chroma_width, chroma_height) = format.chroma_size(size.width, size.height);
    let mut planes = vec![make(size.width, size.height, 1, 0)];
    if format.interleaved_chroma {
        planes.push(make(chroma_width, chroma_height, 2, 50));
    } else {
        planes.push(make(chroma_width, chroma_height, 1, 50));
        planes.push(make(chroma_width, chroma_height, 1, 90));
    }
    let alpha = format.alpha.then(|| make(size.width, size.height, 1, 20));
    OwnedPlanes {
        format,
        planes,
        alpha,
        size,
        color,
    }
}

pub(super) fn sdr(
    matrix: ColorMatrix,
    range: ColorRange,
    primaries: ColorPrimaries,
) -> ColorMetadata {
    ColorMetadata {
        primaries,
        transfer: TransferFunction::Bt709,
        matrix,
        range,
        dynamic_range: DynamicRange::Sdr,
    }
}

fn presentation(source: RenderSize, canvas: RenderSize) -> SourcePresentation {
    SourcePresentation {
        output_size: canvas,
        canvas,
        ..SourcePresentation::identity(source)
    }
}

/// `view` composited once at identity: the picture as the composite samples it.
fn identity_graph(view: SourceView<'_>, canvas: RenderSize) -> RenderGraph<'_> {
    let mut graph = RenderGraph::new(canvas);
    let node = graph.add_source(view);
    let output = graph
        .add_composite(vec![GraphLayer {
            source: node,
            visual: LayerTransform {
                position: [0.5, 0.5],
                anchor: [0.5, 0.5],
                scale: [1.0, 1.0],
                rotation_degrees: 0.0,
                opacity: 1.0,
            },
            blend_mode: BlendMode::Normal,
        }])
        .expect("composite");
    graph.set_output(output).expect("output");
    graph
}

/// Draws a GPU texture and a CPU source through [`identity_graph`] and compares them.
fn compare(
    parity: &Parity,
    name: &str,
    canvas: RenderSize,
    tolerance: Tolerance,
    texture: &crate::RenderedTexture,
    source: &crate::CpuSource,
) {
    let gpu_graph = identity_graph(SourceView::from(texture), canvas);
    let gpu = parity
        .gpu
        .read_rgba8(&parity.gpu.execute_graph(&gpu_graph).expect("GPU draws"))
        .expect("readback");
    let cpu_graph = identity_graph(SourceView::cpu(source), canvas);
    let cpu = parity
        .cpu
        .execute_graph(&cpu_graph)
        .expect("CPU draws")
        .read_rgba8();
    assert_close(name, canvas, parity.filtered(tolerance), &gpu, &cpu);
}

fn check_yuv(
    parity: &Parity,
    name: &str,
    planes: OwnedPlanes,
    presentation: SourcePresentation,
    policy: ColorPolicy,
    tolerance: Tolerance,
) {
    let (prepared, _) = parity
        .gpu
        .prepare_yuv_presented(planes.frame(), presentation, policy)
        .expect("GPU presents");
    let (texture, pending) = prepared.into_parts();
    if let Some(pending) = &pending {
        assert!(parity.gpu.submit_pending_source(pending));
    }
    let (source, _) = parity
        .cpu
        .present_yuv(Arc::new(planes), presentation, policy)
        .expect("CPU presents");
    compare(
        parity,
        name,
        presentation.output_size,
        tolerance,
        &texture,
        &source,
    );
}

fn sized(width: u32, height: u32) -> RenderSize {
    RenderSize::new(width, height).expect("size")
}

#[test]
fn sdr_formats_present_alike() {
    let parity = Parity::new();
    let bt709 = sdr(
        ColorMatrix::Bt709,
        ColorRange::Limited,
        ColorPrimaries::Bt709,
    );
    let cases = [
        ("i420", YuvFormat::I420, bt709),
        ("nv12", YuvFormat::NV12, bt709),
        ("p010", YuvFormat::P010, bt709),
        ("yuv420p10", YuvFormat::planar(1, 1, 10), bt709),
        ("yuv444p", YuvFormat::planar(0, 0, 8), bt709),
        ("yuv422p", YuvFormat::planar(1, 0, 8), bt709),
        (
            "bt601-full",
            YuvFormat::I420,
            sdr(ColorMatrix::Bt601, ColorRange::Full, ColorPrimaries::Bt709),
        ),
        (
            "bt2020-sdr",
            YuvFormat::planar(1, 1, 10),
            sdr(
                ColorMatrix::Bt2020Ncl,
                ColorRange::Limited,
                ColorPrimaries::Bt2020,
            ),
        ),
    ];
    let size = sized(64, 48);
    for (name, format, color) in cases {
        check_yuv(
            &parity,
            &format!("present-{name}"),
            frame(format, size, color),
            presentation(size, size),
            ColorPolicy::RejectHdr,
            Tolerance::Close,
        );
    }
}

#[test]
fn placement_presents_alike() {
    let parity = Parity::new();
    let bt709 = sdr(
        ColorMatrix::Bt709,
        ColorRange::Limited,
        ColorPrimaries::Bt709,
    );
    let source = sized(80, 48);
    let large = sized(160, 96);
    let canvas = sized(96, 64);
    let cases = [
        ("contain", source, presentation(source, canvas)),
        ("shrink", source, presentation(source, sized(30, 22))),
        ("shrink-far", large, presentation(large, sized(18, 12))),
        (
            "turned-mirrored",
            source,
            SourcePresentation {
                orientation: Orientation {
                    rotation: Rotation::Deg90,
                    mirror: true,
                },
                ..presentation(source, canvas)
            },
        ),
        (
            "half-turn",
            source,
            SourcePresentation {
                orientation: Orientation {
                    rotation: Rotation::Deg180,
                    mirror: false,
                },
                ..presentation(source, canvas)
            },
        ),
        (
            "cropped-anamorphic",
            source,
            SourcePresentation {
                visible_rect: Rect {
                    x: 6,
                    y: 4,
                    width: 60,
                    height: 36,
                },
                sample_aspect_ratio: (4, 3),
                chroma_siting: ChromaLocation::Left,
                ..presentation(source, canvas)
            },
        ),
    ];
    for (name, frame_size, presentation) in cases {
        check_yuv(
            &parity,
            &format!("place-{name}"),
            frame(YuvFormat::I420, frame_size, bt709),
            presentation,
            ColorPolicy::RejectHdr,
            Tolerance::Close,
        );
    }
}

#[test]
fn alpha_planes_and_hdr_present_alike() {
    let parity = Parity::new();
    let size = sized(64, 48);
    let bt709 = sdr(ColorMatrix::Bt709, ColorRange::Full, ColorPrimaries::Bt709);
    check_yuv(
        &parity,
        "present-alpha",
        frame(YuvFormat::planar(0, 0, 16).with_alpha(), size, bt709),
        presentation(size, sized(80, 50)),
        ColorPolicy::RejectHdr,
        Tolerance::Close,
    );
    for transfer in [TransferFunction::Pq, TransferFunction::Hlg] {
        let color = ColorMetadata {
            primaries: ColorPrimaries::Bt2020,
            transfer,
            matrix: ColorMatrix::Bt2020Ncl,
            range: ColorRange::Limited,
            dynamic_range: DynamicRange::Hdr,
        };
        check_yuv(
            &parity,
            &format!("present-{transfer:?}"),
            frame(YuvFormat::P010, size, color),
            presentation(size, size),
            ColorPolicy::ToneMapHdr(crate::hdr::HdrToneMap::default()),
            Tolerance::Edges,
        );
    }
}

#[test]
fn rgba_sources_present_alike() {
    let parity = Parity::new();
    let size = sized(60, 40);
    let canvas = sized(96, 64);
    let card = super::cpu_parity::test_card(size, false);
    // Straight alpha: undo the card's premultiplication.
    let straight = card
        .chunks(4)
        .flat_map(|pixel| {
            let alpha = u16::from(pixel[3]).max(1);
            #[allow(clippy::cast_possible_truncation)]
            let channel = |value: u8| ((u16::from(value) * 255 + alpha / 2) / alpha).min(255) as u8;
            [
                channel(pixel[0]),
                channel(pixel[1]),
                channel(pixel[2]),
                pixel[3],
            ]
        })
        .collect::<Vec<u8>>();
    for (name, pixels, alpha) in [
        ("straight", straight, SourceAlpha::Straight),
        ("premultiplied", card, SourceAlpha::Premultiplied),
    ] {
        let presentation = presentation(size, canvas);
        let upload = parity.gpu.upload_rgba8(size, &pixels).expect("upload");
        let prepared = parity
            .gpu
            .prepare_rgba_presented(upload, size, presentation, alpha)
            .expect("GPU presents");
        let (texture, pending) = prepared.into_parts();
        if let Some(pending) = &pending {
            assert!(parity.gpu.submit_pending_source(pending));
        }
        let source = parity
            .cpu
            .present_rgba8(Arc::new(pixels), size, 0, presentation, alpha)
            .expect("CPU presents");
        compare(
            &parity,
            &format!("rgba-{name}"),
            canvas,
            Tolerance::Close,
            &texture,
            &source,
        );
    }
}

#[test]
fn a_premultiplied_rgba_source_presents_as_its_straight_picture() {
    let parity = Parity::new();
    let size = sized(16, 16);
    let straight = (0..256_u16)
        .flat_map(|alpha| {
            let code = |factor: u16| ((alpha * factor + 29) % 256) as u8;
            [code(37), code(91), 255 - alpha as u8, alpha as u8]
        })
        .collect::<Vec<u8>>();
    let premultiplied = straight
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[red, green, blue, alpha]| {
            let times = |code: u8| ((u16::from(code) * u16::from(alpha) + 127) / 255) as u8;
            [times(red), times(green), times(blue), alpha]
        })
        .collect::<Vec<u8>>();
    let drawn = |pixels: &[u8], alpha: SourceAlpha| {
        let presentation = presentation(size, size);
        let (texture, pending) = parity
            .gpu
            .prepare_rgba8_presented(
                SourcePlane {
                    bytes: pixels,
                    stride: 64,
                },
                size,
                presentation,
                alpha,
            )
            .expect("GPU presents")
            .into_parts();
        if let Some(pending) = &pending {
            assert!(parity.gpu.submit_pending_source(pending));
        }
        let gpu = parity
            .gpu
            .read_rgba8(
                &parity
                    .gpu
                    .execute_graph(&identity_graph(SourceView::from(&texture), size))
                    .expect("GPU draws"),
            )
            .expect("readback");
        let source = parity
            .cpu
            .present_rgba8(Arc::new(pixels.to_vec()), size, 0, presentation, alpha)
            .expect("CPU presents");
        let cpu = parity
            .cpu
            .execute_graph(&identity_graph(SourceView::cpu(&source), size))
            .expect("CPU draws")
            .read_rgba8();
        [gpu, cpu]
    };
    let [gpu_straight, cpu_straight] = drawn(&straight, SourceAlpha::Straight);
    let [gpu_premultiplied, cpu_premultiplied] = drawn(&premultiplied, SourceAlpha::Premultiplied);
    for (renderer, from_straight, from_premultiplied) in [
        ("GPU", gpu_straight, gpu_premultiplied),
        ("CPU", cpu_straight, cpu_premultiplied),
    ] {
        for (index, (expected, got)) in from_straight
            .as_chunks::<4>()
            .0
            .iter()
            .zip(from_premultiplied.as_chunks::<4>().0)
            .enumerate()
        {
            let alpha = straight[index * 4 + 3];
            let allowed = u8::from(alpha != 0 && alpha != 255);
            assert!(
                expected
                    .iter()
                    .zip(got)
                    .all(|(a, b)| a.abs_diff(*b) <= allowed),
                "{renderer} alpha {alpha}: straight {expected:?}, premultiplied {got:?}"
            );
        }
    }
}

#[test]
fn the_table_path_equals_the_per_pixel_path() {
    use crate::RenderControls;

    let bt709 = sdr(
        ColorMatrix::Bt709,
        ColorRange::Limited,
        ColorPrimaries::Bt709,
    );
    let canvas = sized(24, 16);
    // Grids from 1x1 (upscaled, same size) to 8x8, and uneven ones through the aspect ratio.
    let sources = [
        (sized(16, 12), None, (1, 1)),
        (canvas, None, (1, 1)),
        (sized(60, 40), None, (1, 1)),
        (sized(96, 64), Some((5, 3, 80, 52)), (4, 3)),
        (sized(132, 88), None, (1, 2)),
        (sized(192, 128), None, (1, 1)),
    ];
    let sitings = [
        ChromaLocation::Left,
        ChromaLocation::Center,
        ChromaLocation::TopLeft,
        ChromaLocation::Unspecified,
    ];
    for budget in [64, 12] {
        // Bands of three rows put seams inside every picture.
        let renderer = crate::CpuRenderer::with_band_rows(2, 3);
        renderer.set_quality_controls(budget);
        for format in [YuvFormat::I420, YuvFormat::NV12, YuvFormat::P010] {
            for &(size, crop, sample_aspect_ratio) in &sources {
                for exif in 1..=8 {
                    let presentation = SourcePresentation {
                        visible_rect: crop.map_or(
                            SourcePresentation::identity(size).visible_rect,
                            |(x, y, width, height)| Rect {
                                x,
                                y,
                                width,
                                height,
                            },
                        ),
                        orientation: Orientation::from_exif(exif).expect("orientation"),
                        sample_aspect_ratio,
                        chroma_siting: sitings[usize::from(exif) % sitings.len()],
                        ..presentation(size, canvas)
                    };
                    let (source, _) = renderer
                        .present_yuv(
                            Arc::new(frame(format, size, bt709)),
                            presentation,
                            ColorPolicy::RejectHdr,
                        )
                        .expect("present");
                    assert!(
                        source.presented_by(&renderer, true).stored_bits()
                            == source.presented_by(&renderer, false).stored_bits(),
                        "{format:?} {size:?} crop {crop:?} aspect {sample_aspect_ratio:?} exif \
                         {exif} budget {budget}"
                    );
                }
            }
        }
    }
}

#[test]
fn the_rgba_table_path_equals_the_per_pixel_path() {
    use crate::RenderControls;

    let canvas = sized(24, 16);
    for budget in [64, 12] {
        let renderer = crate::CpuRenderer::with_band_rows(2, 3);
        renderer.set_quality_controls(budget);
        for size in [sized(16, 12), canvas, sized(60, 40), sized(192, 128)] {
            let card = super::cpu_parity::test_card(size, false);
            // Straight alpha reads the card as straight color: translucent corners stay soft.
            for alpha in [SourceAlpha::Straight, SourceAlpha::Premultiplied] {
                for exif in 1..=8 {
                    let presentation = SourcePresentation {
                        orientation: Orientation::from_exif(exif).expect("orientation"),
                        sample_aspect_ratio: if exif % 3 == 0 { (4, 3) } else { (1, 1) },
                        ..presentation(size, canvas)
                    };
                    let source = renderer
                        .present_rgba8(Arc::new(card.clone()), size, 0, presentation, alpha)
                        .expect("present");
                    assert!(
                        source.presented_by(&renderer, true).stored_bits()
                            == source.presented_by(&renderer, false).stored_bits(),
                        "{size:?} {alpha:?} exif {exif} budget {budget}"
                    );
                }
            }
            // Linear half floats past both ends of `0..1`.
            let linear = card
                .iter()
                .flat_map(|&code| {
                    half::f16::from_f32(f32::from(code) / 200.0 - 0.1)
                        .to_bits()
                        .to_le_bytes()
                })
                .collect::<Vec<u8>>();
            for exif in [1, 6] {
                let presentation = SourcePresentation {
                    orientation: Orientation::from_exif(exif).expect("orientation"),
                    ..presentation(size, canvas)
                };
                let source = renderer
                    .present_linear_rgba16f(Arc::new(linear.clone()), size, 0, presentation)
                    .expect("present");
                assert!(
                    source.presented_by(&renderer, true).stored_bits()
                        == source.presented_by(&renderer, false).stored_bits(),
                    "linear {size:?} exif {exif} budget {budget}"
                );
            }
        }
    }
}

#[test]
fn the_cpu_reads_an_unspecified_siting_of_horizontally_subsampled_chroma_as_left() {
    let parity = Parity::new();
    let color = sdr(
        ColorMatrix::Bt709,
        ColorRange::Limited,
        ColorPrimaries::Bt709,
    );
    let size = sized(64, 48);
    let drawn = |format, siting| {
        let presentation = SourcePresentation {
            chroma_siting: siting,
            ..presentation(size, size)
        };
        let (source, _) = parity
            .cpu
            .present_yuv(
                Arc::new(frame(format, size, color)),
                presentation,
                ColorPolicy::RejectHdr,
            )
            .expect("CPU presents");
        parity
            .cpu
            .execute_graph(&identity_graph(SourceView::cpu(&source), size))
            .expect("CPU draws")
            .read_rgba8()
    };
    for format in [YuvFormat::planar(1, 0, 10), YuvFormat::planar(2, 0, 8)] {
        let unspecified = drawn(format, ChromaLocation::Unspecified);
        assert_eq!(
            unspecified,
            drawn(format, ChromaLocation::Left),
            "{format:?}"
        );
        assert_ne!(
            unspecified,
            drawn(format, ChromaLocation::Center),
            "{format:?}"
        );
    }
    assert_eq!(
        drawn(YuvFormat::I420, ChromaLocation::Unspecified),
        drawn(YuvFormat::I420, ChromaLocation::Center)
    );
}

#[test]
fn a_linear_frame_holding_nan_composites_without_panicking() {
    let size = sized(2, 2);
    let pixels = [[0x7e00_u16, 0, 0, 0x3800], [0x3800, 0x3800, 0x3800, 0x3c00]]
        .iter()
        .cycle()
        .take(4)
        .flatten()
        .flat_map(|half| half.to_le_bytes())
        .collect::<Vec<u8>>();
    let renderer = crate::CpuRenderer::new(1);
    let source = renderer
        .present_linear_rgba16f(Arc::new(pixels), size, 0, presentation(size, size))
        .expect("present");
    let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut graph = RenderGraph::new(size);
        graph.set_blend_space(crate::BlendSpace::LinearLight);
        let node = graph.add_source(SourceView::cpu(&source));
        let output = graph
            .add_composite_over(
                vec![GraphLayer {
                    source: node,
                    visual: LayerTransform {
                        position: [0.5, 0.5],
                        anchor: [0.5, 0.5],
                        scale: [1.0, 1.0],
                        rotation_degrees: 0.0,
                        opacity: 1.0,
                    },
                    blend_mode: BlendMode::Normal,
                }],
                crate::Color::rgba(1.0, 1.0, 1.0, 1.0),
            )
            .expect("composite");
        graph.set_output(output).expect("output");
        renderer
            .execute_graph(&graph)
            .map(|frame| frame.read_rgba8())
    }));
    assert!(
        matches!(drawn, Ok(Ok(_))),
        "{:?}",
        drawn.map_err(|panic| panic.downcast_ref::<String>().cloned().unwrap_or_default())
    );
}

fn half_bytes(rows: &[&[u16]], stride: usize) -> Vec<u8> {
    rows.iter()
        .flat_map(|row| {
            let mut bytes = row
                .iter()
                .flat_map(|half| half.to_le_bytes())
                .collect::<Vec<u8>>();
            bytes.resize(stride, 0xff);
            bytes
        })
        .collect()
}

const NON_FINITE_PIXEL: [u16; 4] = [0x7e00, 0x7c00, 0xfc00, 0x3c00];
const SANITIZED_PIXEL: [u16; 4] = [0x0000, 0x7bff, 0xfbff, 0x3c00];

#[test]
fn a_linear_frame_presents_non_finite_halves_as_zero_or_the_largest_half() {
    let size = sized(2, 2);
    let renderer = crate::CpuRenderer::new(1);
    let stored = |pixels: Vec<u8>, stride: u32| {
        renderer
            .present_linear_rgba16f(Arc::new(pixels), size, stride, presentation(size, size))
            .expect("present")
            .presented_by(&renderer, false)
            .stored_bits()
    };
    let row = [NON_FINITE_PIXEL, NON_FINITE_PIXEL].concat();
    let sanitized_row = [SANITIZED_PIXEL, SANITIZED_PIXEL].concat();
    let expected = stored(half_bytes(&[&sanitized_row, &sanitized_row], 16), 0);
    assert!(
        expected
            .iter()
            .flatten()
            .all(|&bits| half::f16::from_bits(bits).is_finite()),
        "{expected:?}"
    );
    assert_eq!(stored(half_bytes(&[&row, &row], 16), 0), expected);
    assert_eq!(stored(half_bytes(&[&row, &row], 24), 24), expected);
}

#[test]
fn a_short_or_narrow_linear_frame_is_refused() {
    let size = sized(2, 2);
    let renderer = crate::CpuRenderer::new(1);
    let row = [NON_FINITE_PIXEL, NON_FINITE_PIXEL].concat();
    for (pixels, stride) in [
        (half_bytes(&[&row], 16), 0),
        (half_bytes(&[&row, &row], 16), 8),
        (half_bytes(&[&row, &row], 24), 16),
    ] {
        assert!(matches!(
            renderer.present_linear_rgba16f(
                Arc::new(pixels),
                size,
                stride,
                presentation(size, size)
            ),
            Err(crate::RenderError::InvalidImageData)
        ));
    }
}

#[test]
fn a_finite_linear_frame_is_presented_without_a_copy() {
    let size = sized(2, 2);
    let renderer = crate::CpuRenderer::new(1);
    let row = [[0x7bff, 0xfbff, 0x3800, 0x3c00], SANITIZED_PIXEL].concat();
    for stride in [0, 24] {
        let pixels = Arc::new(half_bytes(&[&row, &row], if stride == 0 { 16 } else { 24 }));
        let source = renderer
            .present_linear_rgba16f(pixels.clone(), size, stride, presentation(size, size))
            .expect("present");
        assert_eq!(Arc::strong_count(&pixels), 2, "{stride}");
        drop(source);
    }
    let mixed = [NON_FINITE_PIXEL, SANITIZED_PIXEL].concat();
    let pixels = Arc::new(half_bytes(&[&mixed, &mixed], 16));
    let _source = renderer
        .present_linear_rgba16f(pixels.clone(), size, 0, presentation(size, size))
        .expect("present");
    assert_eq!(Arc::strong_count(&pixels), 1);
}

#[derive(Copy, Clone, Debug)]
enum Fit {
    PresentedRgba,
    PresentedI420,
    Composited,
}

fn white_row_on_black(size: RenderSize, row: u32) -> (Vec<u8>, OwnedPlanes) {
    let per_row = |lit: u8, dark: u8| {
        (0..size.height).flat_map(move |y| {
            std::iter::repeat_n(if y == row { lit } else { dark }, size.width as usize)
        })
    };
    let rgba = per_row(255, 0).flat_map(|v| [v, v, v, 255]).collect();
    let chroma = (size.width.div_ceil(2), size.height.div_ceil(2));
    let flat = vec![128; (chroma.0 * chroma.1) as usize];
    let planes = OwnedPlanes {
        format: YuvFormat::I420,
        planes: vec![
            (per_row(235, 16).collect(), size.width),
            (flat.clone(), chroma.0),
            (flat, chroma.0),
        ],
        alpha: None,
        size,
        color: sdr(
            ColorMatrix::Bt709,
            ColorRange::Limited,
            ColorPrimaries::Bt709,
        ),
    };
    (rgba, planes)
}

fn fitted_white_row(
    parity: &Parity,
    fit: Fit,
    size: RenderSize,
    canvas: RenderSize,
    row: u32,
) -> [Vec<u8>; 2] {
    let (rgba, planes) = white_row_on_black(size, row);
    let output = match fit {
        Fit::Composited => size,
        Fit::PresentedRgba | Fit::PresentedI420 => canvas,
    };
    let presentation = presentation(size, output);
    let prepared = match fit {
        Fit::PresentedI420 => {
            parity
                .gpu
                .prepare_yuv_presented(planes.frame(), presentation, ColorPolicy::RejectHdr)
                .expect("GPU presents")
                .0
        }
        Fit::PresentedRgba | Fit::Composited => {
            let upload = parity.gpu.upload_rgba8(size, &rgba).expect("upload");
            parity
                .gpu
                .prepare_rgba_presented(upload, size, presentation, SourceAlpha::Straight)
                .expect("GPU presents")
        }
    };
    let (texture, pending) = prepared.into_parts();
    if let Some(pending) = &pending {
        assert!(parity.gpu.submit_pending_source(pending));
    }
    let gpu_picture = parity
        .gpu
        .execute_graph(&identity_graph(SourceView::from(&texture), canvas))
        .expect("GPU draws");
    let source = match fit {
        Fit::PresentedI420 => {
            parity
                .cpu
                .present_yuv(Arc::new(planes), presentation, ColorPolicy::RejectHdr)
                .expect("CPU presents")
                .0
        }
        Fit::PresentedRgba | Fit::Composited => parity
            .cpu
            .present_rgba8(Arc::new(rgba), size, 0, presentation, SourceAlpha::Straight)
            .expect("CPU presents"),
    };
    let cpu_picture = parity
        .cpu
        .execute_graph(&identity_graph(SourceView::cpu(&source), canvas))
        .expect("CPU draws");
    [
        cpu_picture.read_rgba8(),
        parity.gpu.read_rgba8(&gpu_picture).expect("readback"),
    ]
}

const FITS: [Fit; 3] = [Fit::PresentedRgba, Fit::PresentedI420, Fit::Composited];

fn white_row_peaks(parity: &Parity, fit: Fit, height: u32) -> [(u8, u8); 2] {
    let (size, canvas) = (sized(8, height), sized(8, 1080));
    let first = height / 2;
    let mut peaks = [(u8::MAX, 0); 2];
    for row in first..first + 24 {
        for (range, drawn) in peaks
            .iter_mut()
            .zip(fitted_white_row(parity, fit, size, canvas, row))
        {
            let peak = drawn.chunks(4).map(|pixel| pixel[0]).max().unwrap_or(0);
            *range = (range.0.min(peak), range.1.max(peak));
        }
    }
    peaks
}

#[test]
fn a_thin_line_keeps_its_contrast_when_a_source_is_fitted_one_to_two_times_smaller() {
    let parity = Parity::new();
    for height in [1600, 1964, 2000, 2160, 2200] {
        for fit in FITS {
            let peaks = white_row_peaks(&parity, fit, height);
            println!("{height} rows in 1080, {fit:?}: {peaks:?} (CPU, GPU)");
            for (darkest, brightest) in peaks {
                assert!(
                    u16::from(brightest) <= 2 * u16::from(darkest) + 2,
                    "{height} rows in 1080, {fit:?}: {darkest} to {brightest}"
                );
            }
        }
    }
}

#[test]
fn both_renderers_read_a_fitted_source_with_the_same_samples() {
    let parity = Parity::new();
    for height in [1080, 1440, 1501, 1523, 2160, 2171] {
        for fit in FITS {
            for row in [height / 2, height / 2 + 1, height / 2 + 2] {
                let [cpu, gpu] =
                    fitted_white_row(&parity, fit, sized(8, height), sized(8, 1080), row);
                let worst = cpu.iter().zip(&gpu).map(|(a, b)| a.abs_diff(*b)).max();
                assert!(
                    worst.unwrap_or(0) <= 3,
                    "{height} rows in 1080, {fit:?}, row {row}: {worst:?}"
                );
            }
        }
    }
}

fn placed_graph(view: SourceView<'_>, canvas: RenderSize, scale: f32) -> RenderGraph<'_> {
    let mut graph = RenderGraph::new(canvas);
    let source = graph.add_source(view);
    let output = graph
        .add_composite(vec![GraphLayer {
            source,
            visual: LayerTransform {
                position: [0.45, 0.55],
                anchor: [0.5, 0.5],
                scale: [scale, scale],
                rotation_degrees: 10.0,
                opacity: 1.0,
            },
            blend_mode: BlendMode::Normal,
        }])
        .expect("composite");
    graph.set_output(output).expect("output");
    graph
}

fn photo(size: RenderSize, color: ColorMetadata) -> OwnedPlanes {
    let mut state = 0x9e37_79b9_u32;
    let mut plane = |width: u32, height: u32, wave: f32, grain: u32| {
        let mut data = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let (x, y) = (x as f32 / wave, y as f32 / wave);
                let smooth = 128.0 + 40.0 * (x * 1.3 + y).sin() + 40.0 * (y * 0.7 - x * 0.2).cos();
                data.push(smooth as u8 + ((state >> 8) % grain) as u8);
            }
        }
        (data, width)
    };
    let luma = plane(size.width, size.height, 6.0, 16);
    let mut chroma = || plane(size.width / 2, size.height / 2, 20.0, 2);
    OwnedPlanes {
        format: YuvFormat::I420,
        planes: vec![luma, chroma(), chroma()],
        alpha: None,
        size,
        color,
    }
}

#[test]
fn a_reduced_picture_drawn_small_matches_the_full_one() {
    let parity = Parity::new();
    let color = sdr(
        ColorMatrix::Bt709,
        ColorRange::Limited,
        ColorPrimaries::Bt709,
    );
    let size = sized(1280, 960);
    let canvas = sized(960, 540);
    let full = presentation(size, canvas);
    for (scale, reduction) in [(0.2, 2), (0.05, 8)] {
        let mut drawn = Vec::new();
        for shown in [full, full.reduced(reduction)] {
            let planes = Arc::new(photo(size, color));
            let (prepared, _) = parity
                .gpu
                .prepare_yuv_presented(planes.frame(), shown, ColorPolicy::RejectHdr)
                .expect("GPU presents");
            let (texture, pending) = prepared.into_parts();
            if let Some(pending) = &pending {
                assert!(parity.gpu.submit_pending_source(pending));
            }
            let graph = placed_graph(SourceView::from(&texture), canvas, scale);
            let gpu = parity
                .gpu
                .read_rgba8(&parity.gpu.execute_graph(&graph).expect("GPU draws"))
                .expect("readback");
            let (source, _) = parity
                .cpu
                .present_yuv(planes, shown, ColorPolicy::RejectHdr)
                .expect("CPU presents");
            let graph = placed_graph(SourceView::cpu(&source), canvas, scale);
            let cpu = parity
                .cpu
                .execute_graph(&graph)
                .expect("CPU draws")
                .read_rgba8();
            drawn.push([gpu, cpu]);
        }
        let full = &drawn[0][1];
        let sixteen_samples = parity.gpu.filter_sample_limit() < 64;
        let bound = if sixteen_samples { 2.0 } else { 1.5 };
        for (renderer, reduced) in ["GPU", "CPU"].into_iter().zip(&drawn[1]) {
            let covered = full
                .as_chunks::<4>()
                .0
                .iter()
                .zip(reduced.as_chunks::<4>().0)
                .filter(|(full, reduced)| full[3] > 0 || reduced[3] > 0);
            let (sum, count) = covered.fold((0_u64, 0_u64), |(sum, count), (full, reduced)| {
                let off = full
                    .iter()
                    .zip(reduced)
                    .map(|(full, reduced)| u64::from(full.abs_diff(*reduced)))
                    .sum::<u64>();
                (sum + off, count + 4)
            });
            assert!(count > 1_000, "{renderer} at {scale} drew {count} values");
            let mean = sum as f64 / count as f64;
            assert!(mean < bound, "{renderer} at {scale}: {mean:.3} of 255 off");
        }
    }
}

#[test]
fn a_settled_source_draws_the_same_bytes() {
    let cpu = crate::CpuRenderer::new(2);
    let color = sdr(
        ColorMatrix::Bt601,
        ColorRange::Limited,
        ColorPrimaries::Bt709,
    );
    let size = sized(320, 200);
    let canvas = sized(192, 108);
    let planes = Arc::new(frame(YuvFormat::I420, size, color));
    let lent = Arc::downgrade(&planes);
    let (source, _) = cpu
        .present_yuv(planes, presentation(size, canvas), ColorPolicy::RejectHdr)
        .expect("CPU presents");
    let draw = |source: &crate::CpuSource| {
        cpu.execute_graph(&placed_graph(SourceView::cpu(source), canvas, 0.7))
            .expect("CPU draws")
            .read_rgba8()
    };
    let lazy = draw(&source);
    let settled = source.settled(&cpu);
    drop(source);
    assert!(lent.upgrade().is_none(), "the planes are still held");
    assert_eq!(draw(&settled), lazy);
    assert_eq!(settled.retained_bytes(), 172 * 108 * 8);
}

#[test]
fn the_alpha_table_path_equals_the_per_pixel_path() {
    use crate::RenderControls;

    let bt2020 = sdr(
        ColorMatrix::Bt2020Ncl,
        ColorRange::Limited,
        ColorPrimaries::Bt2020,
    );
    let bt709 = sdr(
        ColorMatrix::Bt709,
        ColorRange::Limited,
        ColorPrimaries::Bt709,
    );
    let canvas = sized(24, 16);
    let sources = [
        (sized(16, 12), None),
        (canvas, None),
        (sized(60, 40), None),
        (sized(96, 64), Some((5, 3, 80, 52))),
        (sized(192, 128), None),
    ];
    let mut kinds = [0_usize; 3];
    for budget in [64, 12] {
        let renderer = crate::CpuRenderer::with_band_rows(2, 3);
        renderer.set_quality_controls(budget);
        for format in [
            YuvFormat::I420.with_alpha(),
            YuvFormat::planar(0, 0, 8).with_alpha(),
            YuvFormat::planar(0, 0, 16).with_alpha(),
            YuvFormat::planar(1, 0, 10).with_alpha(),
        ] {
            for color in [bt709, bt2020] {
                for &(size, crop) in &sources {
                    for exif in 1..=8 {
                        let mut planes = frame(format, size, color);
                        // Clear, then the ramp, then opaque, across the frame.
                        let bytes = format.bytes_per_sample() as usize;
                        let most = (1_u32 << format.bit_depth) - 1;
                        let (alpha, stride) = planes.alpha.as_mut().expect("alpha");
                        for line in alpha.chunks_mut(*stride as usize) {
                            for (x, sample) in line.chunks_mut(bytes).enumerate() {
                                let x = x as u32 * 3 / size.width;
                                if x != 1 {
                                    let code = if x == 0 { 0 } else { most };
                                    sample.copy_from_slice(&code.to_le_bytes()[..bytes]);
                                }
                            }
                        }
                        let presentation = SourcePresentation {
                            visible_rect: crop.map_or(
                                SourcePresentation::identity(size).visible_rect,
                                |(x, y, width, height)| Rect {
                                    x,
                                    y,
                                    width,
                                    height,
                                },
                            ),
                            orientation: Orientation::from_exif(exif).expect("orientation"),
                            ..presentation(size, canvas)
                        };
                        let (source, _) = renderer
                            .present_yuv(Arc::new(planes), presentation, ColorPolicy::RejectHdr)
                            .expect("present");
                        let tables = source.presented_by(&renderer, true).stored_bits();
                        assert!(
                            tables == source.presented_by(&renderer, false).stored_bits(),
                            "{format:?} {size:?} crop {crop:?} exif {exif} budget {budget}"
                        );
                        for pixel in tables {
                            kinds[match pixel[3] {
                                0 => 0,
                                0x3c00 => 1,
                                _ => 2,
                            }] += 1;
                        }
                    }
                }
            }
        }
    }
    assert!(kinds.iter().all(|count| *count > 1_000), "{kinds:?}");
}
