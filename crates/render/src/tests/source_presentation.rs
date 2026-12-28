//! Source presentation: external leases, crop, rotation, Exif orientation, sample aspect,
//! alpha, and padded planes.

use super::*;

#[test]
#[allow(clippy::too_many_lines)]
fn gpu_nv12_presentation_retains_its_surface_until_queue_completion() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let (y, uv) = nv12_test_planes(&renderer, 2, 2, &[16; 4], &[128, 128]);
    let y_view = y.create_view(&wgpu::TextureViewDescriptor::default());
    let uv_view = uv.create_view(&wgpu::TextureViewDescriptor::default());
    let rejected_submitted = Arc::new(AtomicBool::new(false));
    let rejected = Arc::new(TestExternalLease::new(&rejected_submitted));
    let rejected_weak = Arc::downgrade(&rejected);
    let size = RenderSize::new(2, 2).expect("size");
    assert!(matches!(
        renderer.prepare_gpu_yuv_presented(
            GpuVideoPlanes {
                y: &y_view,
                chroma: &uv_view,
                v: None,
                format: alpha2_media::YuvFormat::I420,
                size,
                alpha: 1.0,
                color: Some(ColorMetadata::default()),
            },
            SourcePresentation::identity(size),
            ColorPolicy::RejectHdr,
            rejected.clone(),
            None,
        ),
        Err(RenderError::InvalidImageData)
    ));
    drop(rejected);
    assert!(rejected_weak.upgrade().is_none());
    assert!(!rejected_submitted.load(Ordering::Acquire));

    let submitted = Arc::new(AtomicBool::new(false));
    let lease = Arc::new(TestExternalLease::new(&submitted));
    let weak = Arc::downgrade(&lease);
    let (prepared, diagnostics) = renderer
        .prepare_gpu_yuv_presented(
            GpuVideoPlanes {
                y: &y_view,
                chroma: &uv_view,
                v: None,
                format: alpha2_media::YuvFormat::NV12,
                size,
                alpha: 1.0,
                color: Some(ColorMetadata::default()),
            },
            SourcePresentation::identity(size),
            ColorPolicy::RejectHdr,
            lease.clone(),
            None,
        )
        .expect("NV12 source prepares");
    assert_eq!(diagnostics, [] as [crate::ColorDiagnostic; 0]);
    drop(lease);
    let (texture, pending) = prepared.into_parts();
    let pending = pending.expect("conversion remains pending");
    assert_eq!(pending.retained_bytes(), 6);
    assert!(renderer.submit_pending_source(&pending));
    assert!(submitted.load(Ordering::Acquire));
    assert!(weak.upgrade().is_some());
    let pixels = read_rgba8(&renderer, &texture);
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [0, 0, 0, 255])
    );
    // The callback only parks the lease; a bare poll would release it only on backends where
    // conversion finished by the readback's submit.
    renderer
        .reclaim_external_leases()
        .expect("queue completion");
    assert!(weak.upgrade().is_none());
}

#[test]
fn gpu_yuv_presentation_applies_contain_crop_rotation_sar_and_odd_chroma() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let source = RenderSize::new(3, 3).expect("source size");
    let output = RenderSize::new(6, 6).expect("output size");
    let frame = Yuv420Frame {
        y: &[16, 16, 16, 235, 235, 235, 16, 16, 16],
        u: &[128; 4],
        v: &[128; 4],
        y_stride: 3,
        chroma_stride: 2,
        size: source,
        alpha: 1.0,
        color: Some(ColorMetadata::default()),
    };
    assert_eq!(renderer.pipeline_cache_stats().builtins, 0);
    let (target, _) = renderer
        .render_yuv420p_presented(
            frame,
            SourcePresentation {
                output_size: output,
                canvas: output,
                visible_rect: Rect {
                    x: 0,
                    y: 0,
                    width: 3,
                    height: 2,
                },
                orientation: Orientation::rotated(Rotation::Deg90),
                sample_aspect_ratio: (2, 1),
                chroma_siting: ChromaLocation::Left,
            },
            crate::ColorPolicy::RejectHdr,
        )
        .expect("presented YUV frame");
    let pixels = read_rgba8(&renderer, &target);
    let alpha = |x: usize, y: usize| pixels[(y * 6 + x) * 4 + 3];
    assert_eq!(alpha(0, 3), 0, "left contain bar remains transparent");
    assert_eq!(alpha(2, 3), 255, "rotated source occupies the center");
    assert_eq!(alpha(5, 3), 0, "right contain bar remains transparent");
    assert_eq!(
        renderer.pipeline_cache_stats().builtins,
        1 + rgba_readback_pipeline_count(&renderer)
    );
    assert_eq!(renderer.diagnostics().source_submissions, 1);
    let first_uploads = renderer.diagnostics().upload_textures;
    assert_eq!(first_uploads.created, 3);
    assert_eq!(first_uploads.reused, 0);
    assert_eq!(first_uploads.active, 0);
    assert_eq!(first_uploads.available, 3);
    assert_eq!(first_uploads.high_water_bytes, 17);
    let _ = renderer
        .render_yuv420p_presented(
            frame,
            SourcePresentation::identity(source),
            crate::ColorPolicy::RejectHdr,
        )
        .expect("cached YUV pipeline");
    assert_eq!(
        renderer.pipeline_cache_stats().builtins,
        1 + rgba_readback_pipeline_count(&renderer)
    );
    assert_eq!(renderer.diagnostics().source_submissions, 2);
    let second_uploads = renderer.diagnostics().upload_textures;
    assert_eq!(second_uploads.created, 3);
    assert_eq!(second_uploads.reused, 3);
    assert_eq!(second_uploads.discarded, 0);
    assert_eq!(second_uploads.active, 0);
    assert_eq!(second_uploads.available, 3);
}

/// The stored pixel shown at displayed `(x, y)` per the Exif definition of each orientation.
fn exif_stored_pixel(value: u16, x: u32, y: u32, width: u32, height: u32) -> (u32, u32) {
    match value {
        1 => (x, y),
        2 => (width - 1 - x, y),
        3 => (width - 1 - x, height - 1 - y),
        4 => (x, height - 1 - y),
        5 => (y, x),
        6 => (y, height - 1 - x),
        7 => (width - 1 - y, height - 1 - x),
        8 => (width - 1 - y, x),
        _ => unreachable!("Exif orientations are 1-8"),
    }
}

/// Both presentation passes place all eight Exif orientations as the Exif definition does,
/// each output pixel sampling one stored pixel's centre.
#[test]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Small test values.
fn presentation_shows_every_exif_orientation_upright() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let (width, height) = (4_u32, 2_u32);
    let source = RenderSize::new(width, height).expect("source size");
    let colour = |x: u32, y: u32| {
        [
            (x * 60) as u8,
            (y * 200) as u8,
            40 + (x + y * 4) as u8 * 20,
            255,
        ]
    };
    let rgba = (0..height)
        .flat_map(|y| (0..width).flat_map(move |x| colour(x, y)))
        .collect::<Vec<_>>();
    let luma = (0..height)
        .flat_map(|y| (0..width).map(move |x| 16 + 25 * (x + y * width) as u8))
        .collect::<Vec<_>>();
    let rgba_source = renderer.upload_rgba8(source, &rgba).expect("source upload");
    for value in 1..=8 {
        let orientation = Orientation::from_exif(value).expect("Exif orientation");
        let (shown_width, shown_height) = orientation.displayed_size(width, height);
        let output = RenderSize::new(shown_width, shown_height).expect("output size");
        let presentation = SourcePresentation {
            output_size: output,
            canvas: output,
            visible_rect: Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
            orientation,
            sample_aspect_ratio: (1, 1),
            chroma_siting: ChromaLocation::Unspecified,
        };
        let presented = read_rgba8(
            &renderer,
            &renderer
                .render_rgba_presented(
                    rgba_source.texture(),
                    source,
                    presentation,
                    crate::SourceAlpha::Straight,
                )
                .expect("RGBA presentation"),
        );
        let (yuv, _) = renderer
            .render_yuv420p_presented(
                Yuv420Frame {
                    y: &luma,
                    u: &[128; 2],
                    v: &[128; 2],
                    y_stride: width,
                    chroma_stride: 2,
                    size: source,
                    alpha: 1.0,
                    color: Some(ColorMetadata::default()),
                },
                presentation,
                crate::ColorPolicy::RejectHdr,
            )
            .expect("presented YUV frame");
        let yuv = read_rgba8(&renderer, &yuv);
        // Limited-range level expanded to full range; the sRGB round trip leaves it unchanged.
        let gray = |level: u8| ((f32::from(level) - 16.0) * 255.0 / 219.0).round() as u8;
        for y in 0..shown_height {
            for x in 0..shown_width {
                let (stored_x, stored_y) = exif_stored_pixel(value, x, y, width, height);
                let at = ((y * shown_width + x) * 4) as usize;
                let expected = colour(stored_x, stored_y);
                for channel in 0..4 {
                    assert!(
                        presented[at + channel].abs_diff(expected[channel]) <= 1,
                        "Exif {value} RGBA ({x}, {y}): {:?}, stored ({stored_x}, {stored_y}) is {expected:?}",
                        &presented[at..at + 4],
                    );
                }
                let level = luma[(stored_y * width + stored_x) as usize];
                assert!(
                    yuv[at].abs_diff(gray(level)) <= 2,
                    "Exif {value} YUV ({x}, {y}): {}, stored ({stored_x}, {stored_y}) is {}",
                    yuv[at],
                    gray(level),
                );
            }
        }
    }
}

#[test]
fn gpu_yuv_upload_pool_retains_observed_plane_concurrency() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(4, 4).expect("source size");
    let y = [16_u8; 16];
    let u = [128_u8; 4];
    let v = [128_u8; 4];
    let frame = Yuv420Frame {
        y: &y,
        u: &u,
        v: &v,
        y_stride: 4,
        chroma_stride: 2,
        size,
        alpha: 1.0,
        color: Some(ColorMetadata::default()),
    };
    let prepare_batch = || {
        (0..5)
            .map(|_| {
                let (prepared, diagnostics) = renderer
                    .prepare_yuv420p_presented(
                        frame,
                        SourcePresentation::identity(size),
                        ColorPolicy::RejectHdr,
                    )
                    .expect("prepared YUV source");
                assert_eq!(diagnostics, [] as [crate::ColorDiagnostic; 0]);
                prepared.into_parts()
            })
            .collect::<Vec<_>>()
    };
    let submit_batch = |batch: Vec<(RenderedTexture, Option<crate::PendingSourceWork>)>| {
        for (texture, pending) in batch {
            assert!(
                renderer.submit_pending_source(&pending.expect("YUV presentation remains pending"))
            );
            drop(texture);
        }
    };

    let first = prepare_batch();
    let active = renderer.diagnostics().upload_textures;
    assert_eq!(active.created, 15);
    assert_eq!(active.active, 15);
    submit_batch(first);
    let idle = renderer.diagnostics().upload_textures;
    assert_eq!(idle.available, 15);
    assert_eq!(idle.discarded, 0);

    let second = prepare_batch();
    let reused = renderer.diagnostics().upload_textures;
    assert_eq!(reused.created, 15);
    assert_eq!(reused.reused, 15);
    submit_batch(second);
    let final_stats = renderer.diagnostics().upload_textures;
    assert_eq!(final_stats.available, 15);
    assert_eq!(final_stats.discarded, 0);
}

#[test]
fn uniform_arenas_are_reused_at_any_source_count_and_graph_size() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(4, 4).expect("source size");
    let y = [16_u8; 16];
    let u = [128_u8; 4];
    let v = [128_u8; 4];
    let frame = Yuv420Frame {
        y: &y,
        u: &u,
        v: &v,
        y_stride: 4,
        chroma_stride: 2,
        size,
        alpha: 1.0,
        color: Some(ColorMetadata::default()),
    };
    let render_frame = |layers: usize| {
        let batch = (0..5)
            .map(|_| {
                renderer
                    .prepare_yuv420p_presented(
                        frame,
                        SourcePresentation::identity(size),
                        ColorPolicy::RejectHdr,
                    )
                    .expect("prepared YUV source")
                    .0
                    .into_parts()
            })
            .collect::<Vec<_>>();
        for (_, pending) in &batch {
            assert!(renderer.submit_pending_source(pending.as_ref().expect("pending")));
        }
        let views = batch
            .iter()
            .map(|(texture, _)| {
                texture
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default())
            })
            .collect::<Vec<_>>();
        let composite = views
            .iter()
            .take(layers)
            .map(|view| CompositeLayer {
                texture: view,
                visual: visual([0.5, 0.5], 0.8),
                blend_mode: BlendMode::Normal,
            })
            .collect::<Vec<_>>();
        drop(renderer.render_layers(size, &composite).expect("composite"));
    };
    for layers in 1..=5 {
        render_frame(layers);
    }
    let warm = renderer.diagnostics().uniform_buffers;
    for frame in 0..20 {
        render_frame(frame % 5 + 1);
    }
    let after = renderer.diagnostics().uniform_buffers;
    assert_eq!(
        after.created - warm.created,
        0,
        "arenas created after warm-up ({} discarded)",
        after.discarded - warm.discarded
    );
}

#[test]
fn a_frame_converting_its_sources_and_packing_its_output_leases_one_uniform_arena() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(4, 4).expect("source size");
    let y = [16_u8; 16];
    let u = [128_u8; 4];
    let v = [128_u8; 4];
    let frame = Yuv420Frame {
        y: &y,
        u: &u,
        v: &v,
        y_stride: 4,
        chroma_stride: 2,
        size,
        alpha: 1.0,
        color: Some(ColorMetadata::default()),
    };
    let leased = || {
        let stats = renderer.diagnostics().uniform_buffers;
        stats.created + stats.reused
    };
    let sources = (0..5)
        .map(|_| {
            renderer
                .prepare_yuv420p_presented(
                    frame,
                    SourcePresentation::identity(size),
                    ColorPolicy::RejectHdr,
                )
                .expect("prepared YUV source")
                .0
                .into_parts()
        })
        .collect::<Vec<_>>();
    let mut graph = RenderGraph::new(size);
    let layers = sources
        .iter()
        .map(|(texture, _)| GraphLayer {
            source: graph.add_source(SourceView::from_wgpu(texture.view())),
            visual: visual([0.5, 0.5], 0.8),
            blend_mode: BlendMode::Normal,
        })
        .collect::<Vec<_>>();
    let output = graph.add_composite(layers).expect("composite");
    graph.set_output(output).expect("output");
    let pending = sources
        .iter()
        .map(|(_, pending)| pending.as_ref().expect("the conversion is pending"))
        .collect::<Vec<_>>();
    let before = leased();
    renderer
        .render_graph_yuv420p(&graph, &pending, centred(ColorMetadata::default()))
        .expect("the frame renders")
        .wait_ready()
        .expect("the readback maps");
    assert_eq!(leased() - before, 1);
}

#[test]
fn gpu_rgba_presentation_contains_rotates_and_premultiplies() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let source_size = RenderSize::new(1, 2).expect("source size");
    let output_size = RenderSize::new(4, 4).expect("output size");
    let source = renderer
        .upload_rgba8(source_size, &[255, 0, 0, 128, 255, 0, 0, 128])
        .expect("source upload");
    let target = renderer
        .render_rgba_presented(
            source.texture(),
            source_size,
            SourcePresentation {
                output_size,
                canvas: output_size,
                visible_rect: Rect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 2,
                },
                orientation: Orientation::rotated(Rotation::Deg90),
                sample_aspect_ratio: (1, 1),
                chroma_siting: ChromaLocation::Unspecified,
            },
            crate::SourceAlpha::Straight,
        )
        .expect("RGBA presentation");
    let pixels = read_rgba8(&renderer, &target);
    let pixel = |x: usize, y: usize| &pixels[(y * 4 + x) * 4..(y * 4 + x + 1) * 4];
    assert_eq!(pixel(0, 0), [0, 0, 0, 0]);
    assert!(pixel(1, 2)[0].abs_diff(128) <= 1);
    assert_eq!(pixel(1, 2)[1], 0);
    assert!(pixel(1, 2)[3].abs_diff(128) <= 1);
    assert_eq!(pixel(3, 3), [0, 0, 0, 0]);
    assert_eq!(
        renderer.pipeline_cache_stats().builtins,
        1 + rgba_readback_pipeline_count(&renderer)
    );
}

/// A YCbCr frame with alpha is presented premultiplied: a white square on transparent black,
/// scaled 4x, stays white under its alpha at every edge (premultiplied before filtering); half
/// alpha halves every component; the opaque middle matches the opaque format.
#[test]
fn gpu_yuv_with_an_alpha_plane_is_premultiplied_before_it_is_filtered() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(4, 4).expect("source size");
    let output_size = RenderSize::new(16, 16).expect("output size");
    let inside = |index: usize| (1..3).contains(&(index % 4)) && (1..3).contains(&(index / 4));
    // 10-bit full range: white (Y 1023) inside, black around, neutral chroma.
    let luma = widen16(
        &(0..16)
            .map(|index| if inside(index) { 1023 } else { 0 })
            .collect::<Vec<_>>(),
    );
    let chroma = widen16(&[512; 16]);
    let present = |alpha: &[u8]| {
        let presentation = SourcePresentation {
            visible_rect: Rect {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
            },
            ..SourcePresentation::identity(output_size)
        };
        let scope = renderer
            .gpu
            .device()
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let (prepared, _) = renderer
            .prepare_yuv_presented(
                crate::YuvFrame {
                    format: alpha2_media::YuvFormat::planar(0, 0, 10).with_alpha(),
                    planes: [plane(&luma, 8), plane(&chroma, 8), plane(&chroma, 8)],
                    alpha_plane: Some(plane(alpha, 8)),
                    size,
                    alpha: 1.0,
                    color: Some(full_range_bt709()),
                },
                presentation,
                ColorPolicy::RejectHdr,
            )
            .expect("YUV with alpha");
        let (texture, pending) = prepared.into_parts();
        assert!(renderer.submit_pending_source(&pending.expect("pending conversion")));
        let pixels = read_rgba8(&renderer, &texture);
        assert!(pollster::block_on(scope.pop()).is_none(), "validation");
        pixels
    };
    let square = present(&widen16(
        &(0..16)
            .map(|index| if inside(index) { 1023 } else { 0 })
            .collect::<Vec<_>>(),
    ));
    let mut edges = 0;
    for pixel in square.as_chunks::<4>().0 {
        if pixel[3] > 0 && pixel[3] < 255 {
            edges += 1;
        }
        for channel in 0..3 {
            assert!(
                pixel[channel].abs_diff(pixel[3]) <= 1,
                "premultiplied {pixel:?} is not white under its alpha"
            );
        }
    }
    assert!(edges > 0, "the scale left no partly covered edge");
    assert_eq!(
        square[(8 * 16 + 8) * 4..(8 * 16 + 8) * 4 + 4],
        [255; 4],
        "the opaque middle"
    );
    let half = present(&widen16(&[512; 16]));
    for (index, pixel) in half.as_chunks::<4>().0.iter().enumerate() {
        assert!(
            pixel[3].abs_diff(128) <= 1,
            "half alpha at {index}: {pixel:?}"
        );
    }
    assert_eq!(half[0..3], [0; 3], "black in the corner");
    let middle = &half[(8 * 16 + 8) * 4..(8 * 16 + 8) * 4 + 4];
    assert!(
        middle[..3].iter().all(|value| value.abs_diff(128) <= 1),
        "white at half alpha: {middle:?}"
    );
}

fn widen16(codes: &[u16]) -> Vec<u8> {
    codes.iter().flat_map(|code| code.to_le_bytes()).collect()
}

/// A white square on transparent black scaled 4x stays white under its alpha (premultiplied red
/// equals alpha).
#[test]
fn gpu_rgba_presentation_scales_transparent_edges_without_a_dark_fringe() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let source_size = RenderSize::new(4, 4).expect("source size");
    let output_size = RenderSize::new(16, 16).expect("output size");
    let pixels = (0..16)
        .flat_map(|index| {
            let (x, y) = (index % 4, index / 4);
            if (1..3).contains(&x) && (1..3).contains(&y) {
                [255, 255, 255, 255]
            } else {
                [0, 0, 0, 0]
            }
        })
        .collect::<Vec<u8>>();
    let presentation = SourcePresentation::identity(output_size);
    let presentation = SourcePresentation {
        visible_rect: Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        },
        ..presentation
    };
    // A premultiplied source holds the same bytes here.
    for alpha in [
        crate::SourceAlpha::Straight,
        crate::SourceAlpha::Premultiplied,
    ] {
        let scope = renderer
            .gpu
            .device()
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let source = renderer
            .upload_rgba8(source_size, &pixels)
            .expect("source upload");
        let target = renderer
            .render_rgba_presented(source.texture(), source_size, presentation, alpha)
            .expect("RGBA presentation");
        let presented = read_rgba8(&renderer, &target);
        assert!(pollster::block_on(scope.pop()).is_none(), "{alpha:?}");
        let mut edges = 0;
        for pixel in presented.as_chunks::<4>().0 {
            if pixel[3] > 0 && pixel[3] < 255 {
                edges += 1;
            }
            assert!(
                pixel[0].abs_diff(pixel[3]) <= 1,
                "{alpha:?}: premultiplied {pixel:?} is not white under its alpha"
            );
        }
        assert!(
            edges > 0,
            "{alpha:?}: the scale left no partly covered edge"
        );
    }
}

/// A premultiplied source is filtered as is; premultiplying again would square alpha into color.
#[test]
fn gpu_rgba_presentation_keeps_premultiplied_sources_as_they_are() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(1, 1).expect("size");
    let source = renderer
        .upload_rgba8(size, &[128, 0, 0, 128])
        .expect("source upload");
    let target = renderer
        .render_rgba_presented(
            source.texture(),
            size,
            SourcePresentation::identity(size),
            crate::SourceAlpha::Premultiplied,
        )
        .expect("RGBA presentation");
    let pixel = read_rgba8(&renderer, &target);
    assert!(pixel[0].abs_diff(128) <= 1, "{pixel:?}");
    assert!(pixel[3].abs_diff(128) <= 1, "{pixel:?}");
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]
fn f32_to_half(value: f32) -> u16 {
    // Exact for these values: normal halves with short fractions.
    if value == 0.0 {
        return 0;
    }
    let sign = if value < 0.0 { 0x8000 } else { 0 };
    let magnitude = value.abs();
    let exponent = magnitude.log2().floor() as i32;
    let fraction = (magnitude / 2.0_f32.powi(exponent) - 1.0) * 1024.0;
    sign | (((exponent + 15) as u16) << 10) | fraction.round() as u16
}

fn srgb_encode(value: f32) -> f32 {
    let magnitude = value.abs();
    let encoded = if magnitude <= 0.003_130_8 {
        12.92 * magnitude
    } else {
        1.055 * magnitude.powf(1.0 / 2.4) - 0.055
    };
    encoded.copysign(value)
}

/// Linear half-float sources are stored sRGB-encoded and premultiplied, keeping over-white and
/// negative values where the intermediate is half float.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]
fn gpu_linear_sources_keep_values_beyond_sdr_through_presentation() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(4, 1).expect("size");
    // Premultiplied linear: over-white, negative, half-transparent, and color without alpha.
    let pixels = [
        [2.0, 0.5, -0.25, 1.0],
        [4.0, 0.0, 0.0, 0.5],
        [0.25, 0.25, 0.25, 0.5],
        [1.0, 1.0, 1.0, 0.0],
    ];
    let halves = pixels
        .iter()
        .flatten()
        .map(|value| f32_to_half(*value))
        .collect::<Vec<_>>();
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let upload = renderer
        .upload_linear_rgba16f(size, &halves)
        .expect("upload");
    let (target, pending) = renderer
        .prepare_linear_presented(upload, size, SourcePresentation::identity(size))
        .expect("presentation")
        .into_parts();
    renderer.submit_pending_source(&pending.expect("pending work"));
    assert!(pollster::block_on(scope.pop()).is_none());
    let expected = pixels.map(|[red, green, blue, alpha]| {
        if alpha == 0.0 {
            return [0.0; 4];
        }
        let encode = |value: f32| srgb_encode(value / alpha) * alpha;
        [encode(red), encode(green), encode(blue), alpha]
    });
    if renderer.intermediate_format() == wgpu::TextureFormat::Rgba16Float {
        let stored = read_rgba16f(&renderer, &target);
        for (pixel, expected) in stored.as_chunks::<4>().0.iter().zip(&expected) {
            for (value, expected) in pixel.iter().zip(expected) {
                // Half floats hold about three decimal digits.
                assert!(
                    (value - expected).abs() <= expected.abs() * 2e-3 + 1e-3,
                    "{stored:?} is not {expected:?}"
                );
            }
        }
    }
    let shown = read_rgba8(&renderer, &target);
    let expected8 = expected
        .iter()
        .flatten()
        .map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as i32)
        .collect::<Vec<_>>();
    for (value, expected) in shown.iter().zip(expected8) {
        assert!((i32::from(*value) - expected).abs() <= 1, "{shown:?}");
    }
}

#[test]
fn gpu_plane_presentation_samples_only_the_visible_rect_of_a_padded_image() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    // Decoders allocate macroblock-padded images; sampling must normalize against the allocated
    // extent, not the display size.
    let coded = RenderSize::new(2, 4).expect("even size");
    let visible = RenderSize::new(2, 2).expect("even size");
    let luma = [16, 16, 16, 16, 235, 235, 235, 235];
    let (y, uv) = nv12_test_planes(&renderer, 2, 4, &luma, &[128, 128, 128, 128]);
    let y_view = y.create_view(&wgpu::TextureViewDescriptor::default());
    let uv_view = uv.create_view(&wgpu::TextureViewDescriptor::default());
    let submitted = Arc::new(AtomicBool::new(false));
    let presentation = SourcePresentation {
        output_size: visible,
        canvas: visible,
        visible_rect: Rect {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        },
        orientation: Orientation::UPRIGHT,
        sample_aspect_ratio: (1, 1),
        chroma_siting: ChromaLocation::Center,
    };
    let (prepared, diagnostics) = renderer
        .prepare_gpu_yuv_presented(
            GpuVideoPlanes {
                y: &y_view,
                chroma: &uv_view,
                v: None,
                format: alpha2_media::YuvFormat::NV12,
                size: coded,
                alpha: 1.0,
                color: Some(ColorMetadata::default()),
            },
            presentation,
            ColorPolicy::RejectHdr,
            Arc::new(TestExternalLease::new(&submitted)),
            None,
        )
        .expect("padded NV12 source prepares");
    assert_eq!(diagnostics, [] as [crate::ColorDiagnostic; 0]);
    let (texture, pending) = prepared.into_parts();
    assert!(renderer.submit_pending_source(&pending.expect("conversion remains pending")));
    let pixels = read_rgba8(&renderer, &texture);
    // Treating the padded rows as visible would blend the 235-code padding into the bottom.
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [0, 0, 0, 255]),
        "padding leaked into the presented image: {pixels:?}"
    );
}

#[test]
#[expect(clippy::too_many_lines, reason = "two presentations and four refusals")]
fn gpu_planes_with_an_uploaded_alpha_plane_match_a_cpu_upload_with_alpha() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let (width, height, coded_height) = (8_u32, 4_u32, 6_u32);
    let luma = (0..width * coded_height)
        .map(|index| u8::try_from(40 + (index * 7) % 180).expect("a code"))
        .collect::<Vec<_>>();
    let chroma = (0..width * coded_height / 2)
        .map(|index| u8::try_from(90 + (index * 11) % 80).expect("a code"))
        .collect::<Vec<_>>();
    // Away from the ties an 8-bit store rounds either way on some GPUs.
    let alpha = (0..width * height)
        .map(|index| [0_u8, 37, 101, 163, 222, 255][usize::try_from(index % 6).expect("index")])
        .collect::<Vec<_>>();
    let (y, uv) = nv12_test_planes(&renderer, width, coded_height, &luma, &chroma);
    let y_view = y.create_view(&wgpu::TextureViewDescriptor::default());
    let uv_view = uv.create_view(&wgpu::TextureViewDescriptor::default());
    let picture = RenderSize::new(width, height).expect("size");
    let coded = RenderSize::new(width, coded_height).expect("size");
    let format = alpha2_media::YuvFormat::NV12.with_alpha();
    let color = Some(full_range_bt709());
    for output in [picture, RenderSize::new(19, 9).expect("size")] {
        let presentation = SourcePresentation {
            visible_rect: Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
            ..SourcePresentation::identity(output)
        };
        let scope = renderer
            .gpu
            .device()
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let read = |prepared: crate::PreparedSourceTexture| {
            let (texture, pending) = prepared.into_parts();
            assert!(renderer.submit_pending_source(&pending.expect("pending conversion")));
            read_rgba8(&renderer, &texture)
        };
        let submitted = Arc::new(AtomicBool::new(false));
        let (imported, _) = renderer
            .prepare_gpu_yuv_presented(
                GpuVideoPlanes {
                    y: &y_view,
                    chroma: &uv_view,
                    v: None,
                    format,
                    size: coded,
                    alpha: 1.0,
                    color,
                },
                presentation,
                ColorPolicy::RejectHdr,
                Arc::new(TestExternalLease::new(&submitted)),
                Some(crate::CpuAlphaPlane {
                    plane: plane(&alpha, 8),
                    size: picture,
                }),
            )
            .expect("imported planes with alpha");
        let imported = read(imported);
        let rows = usize::try_from(height).expect("rows");
        let (uploaded, _) = renderer
            .prepare_yuv_presented(
                crate::YuvFrame {
                    format,
                    planes: [
                        plane(&luma[..8 * rows], 8),
                        plane(&chroma[..8 * rows / 2], 8),
                        plane(&chroma[..8 * rows / 2], 8),
                    ],
                    alpha_plane: Some(plane(&alpha, 8)),
                    size: picture,
                    alpha: 1.0,
                    color,
                },
                presentation,
                ColorPolicy::RejectHdr,
            )
            .expect("uploaded planes with alpha");
        let uploaded = read(uploaded);
        assert!(pollster::block_on(scope.pop()).is_none(), "validation");
        assert!(
            imported.iter().any(|value| *value > 0 && *value < 255),
            "{imported:?}"
        );
        for (index, (imported, uploaded)) in imported.iter().zip(&uploaded).enumerate() {
            assert!(
                imported.abs_diff(*uploaded) <= 1,
                "{output:?} byte {index}: imported {imported}, uploaded {uploaded}"
            );
        }
    }
    let refused = |format: alpha2_media::YuvFormat, alpha_plane| {
        let submitted = Arc::new(AtomicBool::new(false));
        renderer
            .prepare_gpu_yuv_presented(
                GpuVideoPlanes {
                    y: &y_view,
                    chroma: &uv_view,
                    v: None,
                    format,
                    size: coded,
                    alpha: 1.0,
                    color,
                },
                SourcePresentation::identity(picture),
                ColorPolicy::RejectHdr,
                Arc::new(TestExternalLease::new(&submitted)),
                alpha_plane,
            )
            .map(drop)
    };
    let tall = vec![255_u8; 8 * 7];
    for (what, result) in [
        (
            "an alpha plane for a format without one",
            refused(
                alpha2_media::YuvFormat::NV12,
                Some(crate::CpuAlphaPlane {
                    plane: plane(&alpha, 8),
                    size: picture,
                }),
            ),
        ),
        ("a format with alpha and no plane", refused(format, None)),
        (
            "an alpha plane past the coded size",
            refused(
                format,
                Some(crate::CpuAlphaPlane {
                    plane: plane(&tall, 8),
                    size: RenderSize::new(8, 7).expect("size"),
                }),
            ),
        ),
        (
            "an alpha plane shorter than its size",
            refused(
                format,
                Some(crate::CpuAlphaPlane {
                    plane: plane(&alpha[..24], 8),
                    size: picture,
                }),
            ),
        ),
    ] {
        assert!(
            matches!(result, Err(RenderError::InvalidImageData)),
            "{what}: {result:?}"
        );
    }
}

#[test]
fn gpu_linear_uploads_write_non_finite_halves_as_zero_or_the_largest_half() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(2, 2).expect("size");
    let plane = |pixel: [u16; 4], stride: usize| {
        let mut row = [pixel, pixel]
            .iter()
            .flatten()
            .flat_map(|half| half.to_le_bytes())
            .collect::<Vec<u8>>();
        row.resize(stride, 0xff);
        row.repeat(2)
    };
    let presented = |bytes: Vec<u8>, stride: usize| {
        let scope = renderer
            .gpu
            .device()
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let upload = renderer
            .write_linear_rgba16f(
                size,
                crate::SourcePlane {
                    bytes: &bytes,
                    stride: u32::try_from(stride).expect("stride"),
                },
            )
            .expect("upload");
        let (target, pending) = renderer
            .prepare_linear_presented(upload, size, SourcePresentation::identity(size))
            .expect("presentation")
            .into_parts();
        renderer.submit_pending_source(&pending.expect("pending work"));
        assert!(pollster::block_on(scope.pop()).is_none());
        target
    };
    let non_finite = [0x7e00, 0x7c00, 0xfc00, 0x3c00];
    let sanitized = [0x0000, 0x7bff, 0xfbff, 0x3c00];
    let expected = presented(plane(sanitized, 16), 16);
    for stride in [16, 24] {
        let target = presented(plane(non_finite, stride), stride);
        if renderer.intermediate_format() == wgpu::TextureFormat::Rgba16Float {
            let stored = read_rgba16f(&renderer, &target);
            assert!(stored.iter().all(|value| value.is_finite()), "{stored:?}");
            assert_eq!(stored, read_rgba16f(&renderer, &expected), "{stride}");
        }
        assert_eq!(
            read_rgba8(&renderer, &target),
            read_rgba8(&renderer, &expected)
        );
    }
}

#[test]
fn gpu_planes_with_an_alpha_plane_short_of_the_visible_rect_are_refused_or_drawn_alike() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let (width, height, coded_height) = (8_u32, 4_u32, 6_u32);
    let luma = vec![128_u8; (width * coded_height) as usize];
    let chroma = vec![128_u8; (width * coded_height / 2) as usize];
    let (y, uv) = nv12_test_planes(&renderer, width, coded_height, &luma, &chroma);
    let y_view = y.create_view(&wgpu::TextureViewDescriptor::default());
    let uv_view = uv.create_view(&wgpu::TextureViewDescriptor::default());
    let picture = RenderSize::new(width, height).expect("size");
    let coded = RenderSize::new(width, coded_height).expect("size");
    let format = alpha2_media::YuvFormat::NV12.with_alpha();
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let present = |alpha: &[u8], rows: u32| {
        let submitted = Arc::new(AtomicBool::new(false));
        renderer
            .prepare_gpu_yuv_presented(
                GpuVideoPlanes {
                    y: &y_view,
                    chroma: &uv_view,
                    v: None,
                    format,
                    size: coded,
                    alpha: 1.0,
                    color: Some(full_range_bt709()),
                },
                SourcePresentation::identity(picture),
                ColorPolicy::RejectHdr,
                Arc::new(TestExternalLease::new(&submitted)),
                Some(crate::CpuAlphaPlane {
                    plane: plane(alpha, 8),
                    size: RenderSize::new(width, rows).expect("size"),
                }),
            )
            .map(|(prepared, _)| {
                let (texture, pending) = prepared.into_parts();
                assert!(renderer.submit_pending_source(&pending.expect("pending conversion")));
                read_rgba8(&renderer, &texture)
            })
    };
    let short = vec![255_u8; (width * 2) as usize];
    let first = present(&short, 2);
    let full = present(&vec![200_u8; (width * coded_height) as usize], coded_height)
        .expect("a full alpha plane draws");
    let again = present(&short, 2);
    assert!(pollster::block_on(scope.pop()).is_none(), "validation");
    let alphas = |pixels: &[u8]| {
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[3])
            .collect::<Vec<_>>()
    };
    drop(full);
    match (first, again) {
        (Err(first), Err(again)) => assert!(
            matches!(first, RenderError::InvalidImageData)
                && matches!(again, RenderError::InvalidImageData),
            "{first:?} {again:?}"
        ),
        (first, again) => assert!(
            first.as_ref().ok().map(|pixels| alphas(pixels))
                == again.as_ref().ok().map(|pixels| alphas(pixels)),
            "one short alpha plane drawn twice: first {:?}, after another frame {:?}",
            first.as_ref().map(|pixels| alphas(pixels)),
            again.as_ref().map(|pixels| alphas(pixels))
        ),
    }
}

#[test]
fn gpu_planes_with_an_alpha_plane_are_refused_for_an_overflowing_or_uncovered_visible_rect() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let (width, height, coded_height) = (8_u32, 4_u32, 6_u32);
    let luma = vec![128_u8; (width * coded_height) as usize];
    let chroma = vec![128_u8; (width * coded_height / 2) as usize];
    let (y, uv) = nv12_test_planes(&renderer, width, coded_height, &luma, &chroma);
    let y_view = y.create_view(&wgpu::TextureViewDescriptor::default());
    let uv_view = uv.create_view(&wgpu::TextureViewDescriptor::default());
    let picture = RenderSize::new(width, height).expect("size");
    let coded = RenderSize::new(width, coded_height).expect("size");
    let alpha = vec![255_u8; (width * coded_height) as usize];
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let present = |visible_rect: Rect, rows: u32| {
        let submitted = Arc::new(AtomicBool::new(false));
        renderer
            .prepare_gpu_yuv_presented(
                GpuVideoPlanes {
                    y: &y_view,
                    chroma: &uv_view,
                    v: None,
                    format: alpha2_media::YuvFormat::NV12.with_alpha(),
                    size: coded,
                    alpha: 1.0,
                    color: Some(full_range_bt709()),
                },
                SourcePresentation {
                    visible_rect,
                    ..SourcePresentation::identity(picture)
                },
                ColorPolicy::RejectHdr,
                Arc::new(TestExternalLease::new(&submitted)),
                Some(crate::CpuAlphaPlane {
                    plane: plane(&alpha, 8),
                    size: RenderSize::new(width, rows).expect("size"),
                }),
            )
            .map(|(prepared, _)| {
                let (_, pending) = prepared.into_parts();
                assert!(renderer.submit_pending_source(&pending.expect("pending conversion")));
            })
    };
    let visible = |x: u32, y: u32, width: u32, height: u32| Rect {
        x,
        y,
        width,
        height,
    };
    for (rect, rows) in [
        (visible(u32::MAX, 0, 1, height), height),
        (visible(0, u32::MAX, width, 1), height),
        (visible(0, 0, width, height), height - 1),
        (visible(0, 2, width, height), height + 1),
    ] {
        assert!(
            matches!(present(rect, rows), Err(RenderError::InvalidImageData)),
            "{rect:?} with {rows} alpha rows"
        );
    }
    let drawn = present(visible(0, 2, width, height), height + 2);
    assert!(drawn.is_ok(), "{drawn:?}");
    assert!(pollster::block_on(scope.pop()).is_none(), "validation");
}

fn draw_rect_of(presentation: SourcePresentation) -> [f64; 4] {
    let visible = presentation.visible_rect;
    let source = RenderSize::new(visible.width, visible.height).expect("size");
    let bytes = crate::yuv::presentation_uniform_bytes(
        source,
        presentation,
        crate::yuv::PresentedEncoding::Srgb(crate::SourceAlpha::Straight),
        64.0,
    );
    std::array::from_fn(|index| {
        let at = 32 + index * 4;
        f64::from(f32::from_ne_bytes(
            bytes[at..at + 4].try_into().expect("four bytes"),
        ))
    })
}

#[test]
fn a_reduced_picture_covers_the_same_part_of_the_canvas() {
    let sized = |width, height| RenderSize::new(width, height).expect("size");
    for canvas in [sized(1920, 1080), sized(1081, 607)] {
        for source in [sized(1600, 900), sized(3000, 500), sized(300, 2000)] {
            for value in 1..=8 {
                let full = SourcePresentation {
                    output_size: canvas,
                    canvas,
                    orientation: Orientation::from_exif(value).expect("orientation"),
                    ..SourcePresentation::identity(source)
                };
                let part = |presentation: SourcePresentation| {
                    let size = presentation.output_size;
                    let [x, y, width, height] = draw_rect_of(presentation);
                    [
                        x / f64::from(size.width),
                        y / f64::from(size.height),
                        width / f64::from(size.width),
                        height / f64::from(size.height),
                    ]
                };
                let expected = part(full);
                for reduction in [1, 2, 4, 8, 16] {
                    let reduced = full.reduced(reduction);
                    let found = part(reduced);
                    assert!(
                        expected
                            .iter()
                            .zip(found)
                            .all(|(expected, found)| (expected - found).abs() < 1e-6),
                        "{canvas:?} {source:?} orientation {value} / {reduction}: \
                         {found:?}, not {expected:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn reduction_one_writes_the_same_uniforms() {
    let source = RenderSize::new(1601, 907).expect("size");
    let canvas = RenderSize::new(1081, 607).expect("size");
    let full = SourcePresentation {
        output_size: canvas,
        canvas,
        sample_aspect_ratio: (4, 3),
        ..SourcePresentation::identity(source)
    };
    assert_eq!(full.reduced(1), full);
    let scale = (1081.0 / (1601.0 * (4.0_f64 / 3.0))).min(607.0 / 907.0);
    let (width, height) = (1601.0 * (4.0 / 3.0) * scale, 907.0 * scale);
    #[expect(clippy::cast_possible_truncation, reason = "uniforms are `f32`")]
    let expected = [
        (1081.0 - width) * 0.5,
        (607.0 - height) * 0.5,
        width,
        height,
    ]
    .map(|value| f64::from(value as f32));
    assert_eq!(draw_rect_of(full), expected);
}

#[test]
fn a_huge_source_lowers_its_reduction() {
    let canvas = RenderSize::new(1920, 1080).expect("size");
    for (width, height, stored) in [
        (960, 540, 120),
        (1920, 1080, 240),
        (3840, 2160, 480),
        (4000, 2250, 960),
        (8000, 4500, 1920),
    ] {
        let source = RenderSize::new(width, height).expect("size");
        let presentation = SourcePresentation {
            output_size: canvas,
            canvas,
            ..SourcePresentation::identity(source)
        };
        let reduced = presentation.reduced(16);
        assert_eq!(reduced.output_size.width, stored, "{width} pixels wide");
    }
}
