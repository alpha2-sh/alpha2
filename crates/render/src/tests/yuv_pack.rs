//! Packing renders into YUV: I420 and NV12 packs, caller buffers, and unwritten-buffer consumers.

use super::*;

#[test]
fn gpu_yuv420_readback_produces_limited_range_planes() {
    let _lock = gpu_test_lock();
    for gpu in gpus_by_intermediate() {
        yuv420_readback_on(gpu);
    }
}

fn yuv420_readback_on(gpu: GpuContext) {
    let renderer = Renderer::new(gpu);
    let size = RenderSize::new(8, 4).expect("even size");
    for (color, expected_y) in [
        (Color::rgba(0.0, 0.0, 0.0, 1.0), 16_u8),
        (Color::rgba(1.0, 1.0, 1.0, 1.0), 235_u8),
    ] {
        let target = renderer.render_solid(size, color).expect("solid target");
        let planes = renderer
            .begin_yuv420p_readback(&target, centred(ColorMetadata::default()))
            .expect("YUV readback submits")
            .wait()
            .expect("YUV readback maps");
        assert_eq!(planes.y.len(), 32);
        assert_eq!(planes.u.len(), 8);
        assert_eq!(planes.v.len(), 8);
        assert!(planes.y.iter().all(|value| value.abs_diff(expected_y) <= 1));
        assert!(planes.u.iter().all(|value| value.abs_diff(128) <= 1));
        assert!(planes.v.iter().all(|value| value.abs_diff(128) <= 1));
    }
    let target = renderer
        .render_solid(size, Color::rgba(0.0, 0.0, 0.0, 1.0))
        .expect("solid target");
    let readback = renderer
        .begin_yuv420p_readback(&target, centred(ColorMetadata::default()))
        .expect("packed I420 readback submits");
    readback.wait_ready().expect("packed I420 maps");
    let packed = i420_by_plane_layout(readback);
    assert_eq!(packed.len(), 48);
    assert!(packed[..32].iter().all(|value| value.abs_diff(16) <= 1));
    assert!(packed[32..].iter().all(|value| value.abs_diff(128) <= 1));
    let diagnostics = renderer.diagnostics();
    assert_eq!(diagnostics.readback_submissions, 3);
    assert_eq!(diagnostics.render_passes, 6);
    assert_eq!(diagnostics.copy_operations, 9);
    assert_eq!(diagnostics.copy_bytes, 3 * 48);
}

#[test]
fn gpu_packing_into_caller_buffers_matches_the_allocating_pack() {
    // The native path packs into encoder plane memory and must match the browser path's bytes,
    // strides included.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(8, 4).expect("even size");
    let target = renderer
        .render_solid(size, Color::rgba(0.25, 0.5, 0.75, 1.0))
        .expect("solid target");
    let expected = renderer
        .begin_yuv420p_readback(&target, centred(ColorMetadata::default()))
        .expect("readback submits")
        .wait()
        .expect("readback maps");

    // Strides wider than the plane, as FFmpeg aligns rows.
    let (luma_stride, chroma_stride) = (11_usize, 7_usize);
    let mut y = vec![0xAA_u8; luma_stride * 3 + 8];
    let mut u = vec![0xAA_u8; chroma_stride + 4];
    let mut v = vec![0xAA_u8; chroma_stride + 4];
    let readback = renderer
        .begin_yuv420p_readback(&target, centred(ColorMetadata::default()))
        .expect("second readback submits");
    readback.wait_ready().expect("second readback maps");
    readback
        .finish_into(&mut Yuv420pTargets {
            y: PlaneTarget::new(&mut y, luma_stride),
            u: PlaneTarget::new(&mut u, chroma_stride),
            v: PlaneTarget::new(&mut v, chroma_stride),
        })
        .expect("packs into caller buffers");

    let rows = |bytes: &[u8], stride: usize, width: usize, height: usize| {
        (0..height)
            .flat_map(|row| bytes[row * stride..row * stride + width].to_vec())
            .collect::<Vec<_>>()
    };
    assert_eq!(rows(&y, luma_stride, 8, 4), expected.y);
    assert_eq!(rows(&u, chroma_stride, 4, 2), expected.u);
    assert_eq!(rows(&v, chroma_stride, 4, 2), expected.v);
    // Padding between rows is the caller's, and must be left alone.
    assert_eq!(y[8..luma_stride], [0xAA; 3]);

    let mut small = vec![0_u8; 4];
    let short = renderer
        .begin_yuv420p_readback(&target, centred(ColorMetadata::default()))
        .expect("third readback submits");
    short.wait_ready().expect("third readback maps");
    let mut spare_u = vec![0_u8; 8];
    let mut spare_v = vec![0_u8; 8];
    assert!(
        short
            .finish_into(&mut Yuv420pTargets {
                y: PlaneTarget::new(&mut small, 8),
                u: PlaneTarget::new(&mut spare_u, 4),
                v: PlaneTarget::new(&mut spare_v, 4),
            })
            .is_err()
    );
}

#[test]
fn gpu_joint_uv_pack_preserves_chroma_math_and_i420_layout() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(8, 2).expect("even size");
    let blocks = [
        [[255, 0, 0, 255]; 4],
        [
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 255, 255],
            [0, 0, 0, 255],
        ],
        [
            [255, 0, 255, 255],
            [255, 0, 255, 128],
            [255, 0, 255, 64],
            [255, 255, 255, 0],
        ],
        [
            [255, 255, 0, 255],
            [0, 255, 255, 255],
            [255, 0, 255, 255],
            [255, 255, 255, 255],
        ],
    ];
    let pixels = (0..2)
        .flat_map(|row| {
            blocks
                .iter()
                .flat_map(move |block| [block[row * 2], block[row * 2 + 1]].into_iter().flatten())
        })
        .collect::<Vec<_>>();
    let source = rgba_image_texture(&renderer, size, &pixels);
    let target = renderer
        .render_rgba_presented(
            &source,
            size,
            SourcePresentation::identity(size),
            crate::SourceAlpha::Straight,
        )
        .expect("straight RGBA source presents");

    for matrix in [
        ColorMatrix::Bt601,
        ColorMatrix::Bt709,
        ColorMatrix::Bt2020Ncl,
        ColorMatrix::Rgb,
    ] {
        for range in [ColorRange::Limited, ColorRange::Full] {
            let metadata = ColorMetadata {
                matrix,
                range,
                ..ColorMetadata::default()
            };
            let expected = blocks
                .iter()
                .map(|block| expected_chroma(*block, metadata))
                .collect::<Vec<_>>();
            let planes = renderer
                .begin_yuv420p_readback(&target, centred(metadata))
                .expect("joint UV readback submits")
                .wait()
                .expect("joint UV readback maps");
            assert_eq!(planes.u.len(), blocks.len());
            assert_eq!(planes.v.len(), blocks.len());
            for (index, (expected_u, expected_v)) in expected.iter().copied().enumerate() {
                assert!(
                    planes.u[index].abs_diff(expected_u) <= 1,
                    "{matrix:?} {range:?} block {index} U: {} != {expected_u}",
                    planes.u[index]
                );
                assert!(
                    planes.v[index].abs_diff(expected_v) <= 1,
                    "{matrix:?} {range:?} block {index} V: {} != {expected_v}",
                    planes.v[index]
                );
            }

            let readback = renderer
                .begin_yuv420p_readback(&target, centred(metadata))
                .expect("packed I420 readback submits");
            readback.wait_ready().expect("packed I420 readback maps");
            let packed = i420_by_plane_layout(readback);
            let expected_packed = planes
                .y
                .iter()
                .chain(&planes.u)
                .chain(&planes.v)
                .copied()
                .collect::<Vec<_>>();
            assert_eq!(packed, expected_packed);
        }
    }
}

#[test]
fn readback_rejects_a_target_format_it_cannot_pack() {
    let _lock = gpu_test_lock();
    let gpu = gpu();
    let renderer = Renderer::new(gpu);
    let size = RenderSize::new(4, 4).expect("non-zero size");
    let texture = renderer
        .upload_rgba8(size, &[0_u8; 4 * 4 * 4])
        .expect("uploaded source");
    let unsupported = crate::RenderedTexture::owned(
        size,
        wgpu::TextureFormat::Rg8Unorm,
        texture.texture().clone(),
    );
    assert!(matches!(
        renderer.begin_rgba8_readback(&unsupported),
        Err(crate::RenderError::TextureReadback(
            crate::ReadbackFailure::UnsupportedTarget
        ))
    ));
}

#[test]
fn the_nv12_pack_separates_into_exactly_the_i420_pack_samples() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(16, 8).expect("even size");
    for color in [
        Color::rgba(0.0, 0.0, 0.0, 1.0),
        Color::rgba(1.0, 1.0, 1.0, 1.0),
        Color::rgba(0.25, 0.5, 0.75, 1.0),
        Color::rgba(0.9, 0.1, 0.4, 1.0),
    ] {
        let target = renderer.render_solid(size, color).expect("solid target");
        // Run the NV12 pack first, or its pooled uniforms could inherit an uploaded arena and pass
        // while uploading nothing.
        let (luma, chroma) = nv12_planes(&renderer, &target, size);
        let expected = renderer
            .begin_yuv420p_readback(&target, centred(ColorMetadata::default()))
            .expect("I420 readback submits")
            .wait()
            .expect("I420 readback maps");

        assert_eq!(luma, expected.y, "luma plane must match the I420 pack");
        let (u, v): (Vec<u8>, Vec<u8>) = chroma
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| (pair[0], pair[1]))
            .unzip();
        assert_eq!(u, expected.u, "deinterleaved U must match the I420 pack");
        assert_eq!(v, expected.v, "deinterleaved V must match the I420 pack");
    }
}

#[test]
fn an_nv12_pack_keeps_its_uniforms_until_the_caller_submits() {
    // Returning the pack's uniforms at record time would let the next call overwrite them before
    // submission.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(8, 4).expect("even size");
    let target = renderer
        .render_solid(size, Color::rgba(0.25, 0.5, 0.75, 1.0))
        .expect("solid target");
    let solo = nv12_planes(&renderer, &target, size);
    let interleaved = nv12_planes_with(&renderer, &target, size, || {
        let texture = target
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        renderer
            .render_layers(
                size,
                &[CompositeLayer {
                    texture: &texture,
                    visual: visual([0.5, 0.5], 0.5),
                    blend_mode: BlendMode::Normal,
                }],
            )
            .expect("layers render");
        renderer
            .begin_yuv420p_readback(
                &target,
                centred(ColorMetadata {
                    matrix: ColorMatrix::Bt601,
                    range: ColorRange::Full,
                    ..ColorMetadata::default()
                }),
            )
            .expect("readback submits")
            .wait()
            .expect("readback maps");
    });
    assert_eq!(interleaved, solo);
}

#[test]
fn nv12_plane_targets_or_colours_the_pack_cannot_write_are_refused_before_recording() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(8, 4).expect("even size");
    let target = renderer
        .render_solid(size, Color::rgba(0.25, 0.5, 0.75, 1.0))
        .expect("solid target");
    let plane = |width, height, format, usage| {
        renderer
            .gpu
            .device()
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("nv12 refused plane"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
    };
    let attachment = wgpu::TextureUsages::RENDER_ATTACHMENT;
    let luma = plane(8, 4, wgpu::TextureFormat::R8Unorm, attachment);
    let chroma = plane(4, 2, wgpu::TextureFormat::Rg8Unorm, attachment);
    for (label, luma, chroma) in [
        (
            "sampling-only luma",
            &plane(
                8,
                4,
                wgpu::TextureFormat::R8Unorm,
                wgpu::TextureUsages::TEXTURE_BINDING,
            ),
            &chroma,
        ),
        (
            "full-size chroma",
            &luma,
            &plane(8, 4, wgpu::TextureFormat::Rg8Unorm, attachment),
        ),
        (
            "16-bit luma",
            &plane(8, 4, wgpu::TextureFormat::Rg8Unorm, attachment),
            &chroma,
        ),
    ] {
        let mut encoder = renderer
            .gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        let scope = renderer
            .gpu
            .device()
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let packed = renderer.encode_nv12_pack(
            &target,
            crate::Nv12PlaneTargets {
                luma: &luma.create_view(&wgpu::TextureViewDescriptor::default()),
                chroma: &chroma.create_view(&wgpu::TextureViewDescriptor::default()),
            },
            centred(ColorMetadata::default()),
            &mut encoder,
        );
        assert!(
            matches!(packed, Err(RenderError::InvalidPlaneTarget)),
            "{label}: {:?}",
            packed.err()
        );
        drop(encoder);
        assert!(pollster::block_on(scope.pop()).is_none(), "{label}");
    }
    let wide = ColorMetadata {
        primaries: ColorPrimaries::Bt2020,
        ..ColorMetadata::EXPORT
    };
    let mut encoder = renderer
        .gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    let packed = renderer.encode_nv12_pack(
        &target,
        crate::Nv12PlaneTargets {
            luma: &luma.create_view(&wgpu::TextureViewDescriptor::default()),
            chroma: &chroma.create_view(&wgpu::TextureViewDescriptor::default()),
        },
        centred(wide),
        &mut encoder,
    );
    assert!(
        matches!(packed, Err(RenderError::UnsupportedOutputColor(color)) if color == wide),
        "{:?}",
        packed.err()
    );
}

#[test]
fn every_i420_unpacking_agrees_with_the_nv12_pack_across_many_chroma_rows() {
    // Several chroma rows put V off a 512-byte boundary (200 wide); every unpacking must agree.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(200, 16).expect("even size");
    let (width, height) = (200_usize, 16_usize);
    let code = |index: usize, step: usize, base: usize| {
        u8::try_from(base + index * step % 200).expect("in range")
    };
    let y = (0..width * height)
        .map(|index| code(index, 7, 20))
        .collect::<Vec<_>>();
    let u = (0..width * height / 4)
        .map(|index| code(index, 13, 30))
        .collect::<Vec<_>>();
    let v = (0..width * height / 4)
        .map(|index| code(index, 29, 25))
        .collect::<Vec<_>>();
    let (target, _) = renderer
        .render_yuv420p(
            Yuv420Frame {
                y: &y,
                u: &u,
                v: &v,
                y_stride: 200,
                chroma_stride: 100,
                size,
                alpha: 1.0,
                color: Some(ColorMetadata::default()),
            },
            crate::ColorPolicy::RejectHdr,
        )
        .expect("varying source renders");
    let readback = || {
        renderer
            .begin_yuv420p_readback(&target, centred(ColorMetadata::default()))
            .expect("readback submits")
    };
    let planes = readback().wait().expect("planes");
    let i420 = {
        let pending = readback();
        pending.wait_ready().expect("maps");
        i420_by_plane_layout(pending)
    };
    let mut into = (
        vec![0_u8; 200 * 16],
        vec![0_u8; 100 * 8],
        vec![0_u8; 100 * 8],
    );
    {
        let pending = readback();
        pending.wait_ready().expect("maps");
        pending
            .finish_into(&mut Yuv420pTargets {
                y: PlaneTarget::new(&mut into.0, 200),
                u: PlaneTarget::new(&mut into.1, 100),
                v: PlaneTarget::new(&mut into.2, 100),
            })
            .expect("packs into targets");
    }
    assert!(
        planes
            .u
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            > 8
    );
    assert_eq!(
        i420,
        [planes.y.clone(), planes.u.clone(), planes.v.clone()].concat()
    );
    assert_eq!(
        (into.0, into.1, into.2),
        (planes.y.clone(), planes.u.clone(), planes.v.clone())
    );
    let (luma, chroma) = nv12_planes(&renderer, &target, size);
    assert_eq!(luma, planes.y);
    let (nv12_u, nv12_v): (Vec<u8>, Vec<u8>) = chroma
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| (pair[0], pair[1]))
        .unzip();
    assert_eq!(nv12_u, planes.u);
    assert_eq!(nv12_v, planes.v);
}

#[test]
fn the_nv12_pack_matches_the_i420_pack_on_varying_content() {
    // Varying luma and chroma expose transposed, offset or half-resolution samples.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(8, 4).expect("even size");
    let luma_samples: Vec<u8> = (0..32_u32)
        .map(|index| 16 + u8::try_from(index * 6 % 219).expect("in range"))
        .collect();
    let u_samples: Vec<u8> = (0..8_u32)
        .map(|index| 16 + u8::try_from(index * 27 % 219).expect("in range"))
        .collect();
    let v_samples: Vec<u8> = (0..8_u32)
        .map(|index| 235 - u8::try_from(index * 19 % 219).expect("in range"))
        .collect();
    let (target, _) = renderer
        .render_yuv420p(
            Yuv420Frame {
                y: &luma_samples,
                u: &u_samples,
                v: &v_samples,
                y_stride: 8,
                chroma_stride: 4,
                size,
                alpha: 1.0,
                color: Some(ColorMetadata::default()),
            },
            crate::ColorPolicy::RejectHdr,
        )
        .expect("varying source renders");

    let (luma, chroma) = nv12_planes(&renderer, &target, size);
    let expected = renderer
        .begin_yuv420p_readback(&target, centred(ColorMetadata::default()))
        .expect("I420 readback submits")
        .wait()
        .expect("I420 readback maps");
    assert!(
        expected
            .y
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            > 1,
        "the source must actually vary or this proves nothing"
    );
    assert_eq!(luma, expected.y, "luma plane must match the I420 pack");
    let (u, v): (Vec<u8>, Vec<u8>) = chroma
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| (pair[0], pair[1]))
        .unzip();
    assert_eq!(u, expected.u, "deinterleaved U must match the I420 pack");
    assert_eq!(v, expected.v, "deinterleaved V must match the I420 pack");
}

/// Packs `target` through the NV12 path and reads both planes back.
fn nv12_planes(
    renderer: &Renderer,
    target: &RenderedTexture,
    size: RenderSize,
) -> (Vec<u8>, Vec<u8>) {
    nv12_planes_with(renderer, target, size, || {})
}

/// [`nv12_planes`], running `between` after the pack is recorded and before submission.
fn nv12_planes_with(
    renderer: &Renderer,
    target: &RenderedTexture,
    size: RenderSize,
    between: impl FnOnce(),
) -> (Vec<u8>, Vec<u8>) {
    let context = gpu();
    let chroma_size = RenderSize {
        width: size.width / 2,
        height: size.height / 2,
    };
    let luma = nv12_test_plane(
        &context,
        "nv12 test luma",
        size,
        wgpu::TextureFormat::R8Unorm,
    );
    let chroma = nv12_test_plane(
        &context,
        "nv12 test chroma",
        chroma_size,
        wgpu::TextureFormat::Rg8Unorm,
    );
    // Both planes have the same bytes per row: luma full width at one byte, chroma half at two.
    let row = size
        .width
        .next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let luma_buffer = nv12_test_readback(&context, "nv12 luma readback", row, size.height);
    let chroma_buffer =
        nv12_test_readback(&context, "nv12 chroma readback", row, chroma_size.height);
    let mut encoder = context
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("nv12 test encoder"),
        });
    let pack = renderer
        .encode_nv12_pack(
            target,
            crate::Nv12PlaneTargets {
                luma: &luma.create_view(&wgpu::TextureViewDescriptor::default()),
                chroma: &chroma.create_view(&wgpu::TextureViewDescriptor::default()),
            },
            centred(ColorMetadata::default()),
            &mut encoder,
        )
        .expect("NV12 pack encodes");
    for (texture, buffer, extent) in [
        (&luma, &luma_buffer, size),
        (&chroma, &chroma_buffer, chroma_size),
    ] {
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(extent.height),
                },
            },
            wgpu::Extent3d {
                width: extent.width,
                height: extent.height,
                depth_or_array_layers: 1,
            },
        );
    }
    between();
    context.submit([encoder.finish()]);
    drop(pack);
    (
        unpad_rows(&context, &luma_buffer, row, size.width, size.height),
        unpad_rows(
            &context,
            &chroma_buffer,
            row,
            size.width,
            chroma_size.height,
        ),
    )
}

type YuvConsumer = fn(crate::Yuv420pReadback) -> Result<(), RenderError>;

#[test]
fn every_yuv_readback_consumer_refuses_a_buffer_the_gpu_did_not_write() {
    // A run readback always carries a canary, so a consumer skipping the check would still pass;
    // behind ignored submissions it would encode stale bytes.
    let _lock = gpu_test_lock();
    let _watchdog = NothingHangs::here();
    let consumers: [(&str, YuvConsumer); 3] = [
        ("finish", |readback| readback.finish().map(|_| ())),
        ("finish_into", |readback| {
            let (mut y, mut u, mut v) = (vec![0; 32], vec![0; 8], vec![0; 8]);
            readback.finish_into(&mut Yuv420pTargets {
                y: PlaneTarget::new(&mut y, 8),
                u: PlaneTarget::new(&mut u, 4),
                v: PlaneTarget::new(&mut v, 4),
            })
        }),
        ("finish_mapped", |readback| readback.finish_mapped(|_| ())),
    ];
    for (name, consume) in consumers {
        let renderer = Renderer::new(gpu());
        let size = RenderSize::new(8, 4).expect("even size");
        let target = renderer
            .render_solid(size, Color::rgba(0.25, 0.6, 0.75, 1.0))
            .expect("solid target");
        let scope = renderer
            .gpu
            .device()
            .push_error_scope(wgpu::ErrorFilter::Validation);
        // A readback that ran passes, and its staging buffer goes back to the pool.
        let ran = renderer
            .begin_yuv420p_readback(&target, centred(ColorMetadata::default()))
            .expect("readback submits");
        ran.wait_ready().expect("maps");
        consume(ran).unwrap_or_else(|error| panic!("{name}: a readback the GPU ran: {error}"));
        let pooled = renderer.readback_buffers.stats();
        assert_eq!(pooled.available, 1, "{name}");
        // Encoded but never submitted, like an ignored submission: the pooled buffer maps on time
        // with the earlier frame and canary.
        let mut encoder = renderer
            .gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let mut uniforms = renderer.uniform_buffers.acquire(
            renderer.gpu.device(),
            crate::readback::YUV_PACK_UNIFORM_BYTES,
        );
        let unsubmitted = renderer
            .encode_yuv420p_readback(
                &target,
                centred(ColorMetadata::default()),
                &mut encoder,
                &mut uniforms,
            )
            .expect("encodes");
        drop(encoder);
        let submission = crate::submission_clock::ClockedSubmission::new(
            renderer.gpu.submit([]),
            std::sync::Arc::clone(&renderer.submission_clock),
            0,
        );
        let dropped = renderer.complete_yuv420p_readback(unsubmitted, submission, true);
        dropped.wait_ready().expect("the stale buffer maps");
        assert_eq!(
            consume(dropped),
            Err(RenderError::GpuWorkDropped),
            "{name}: a buffer holding another readback's canary"
        );
        assert_eq!(
            renderer.gpu_lost(),
            Some(RenderError::GpuWorkDropped),
            "{name}"
        );
        assert_eq!(
            renderer.readback_buffers.stats().available,
            pooled.available - 1,
            "{name}: a buffer holding no frame of its readback is not pooled again"
        );
        assert_eq!(
            renderer
                .begin_yuv420p_readback(&target, centred(ColorMetadata::default()))
                .err(),
            Some(RenderError::GpuWorkDropped),
            "{name}: later readbacks are refused"
        );
        assert!(pollster::block_on(scope.pop()).is_none(), "{name}");
    }
}

const TAGGED_PATCH: [u8; 3] = [200, 60, 60];

fn read_back_as(color: ColorMetadata, codes: [u16; 3], depth: u8) -> [u8; 3] {
    let maximum = f32::from((1_u16 << depth) - 1);
    let (linear, _) = crate::convert_yuv_to_linear_rgba(
        crate::YuvSample {
            y: f32::from(codes[0]) / maximum,
            u: f32::from(codes[1]) / maximum,
            v: f32::from(codes[2]) / maximum,
            alpha: 1.0,
        },
        depth,
        Some(color),
        ColorPolicy::ToneMapHdr(crate::hdr::HdrToneMap::default()),
    )
    .expect("a tone-mapping import takes every tag");
    crate::color::encode_srgb([linear[0], linear[1], linear[2]]).map(quantize_unorm8)
}

fn returns_the_patch(back: [u8; 3]) -> bool {
    back.iter()
        .zip(TAGGED_PATCH)
        .all(|(got, want)| got.abs_diff(want) <= 2)
}

fn tags_the_pack_follows() -> Vec<ColorMetadata> {
    let mut tags = Vec::new();
    for primaries in [ColorPrimaries::Bt709, ColorPrimaries::Bt601] {
        for transfer in [TransferFunction::Bt709, TransferFunction::Srgb] {
            for matrix in [
                ColorMatrix::Bt601,
                ColorMatrix::Bt709,
                ColorMatrix::Bt2020Ncl,
            ] {
                for range in [ColorRange::Limited, ColorRange::Full] {
                    tags.push(ColorMetadata {
                        primaries,
                        transfer,
                        matrix,
                        range,
                        dynamic_range: DynamicRange::Sdr,
                    });
                }
            }
        }
    }
    tags
}

fn tags_past_matrix_and_range() -> [(&'static str, ColorMetadata); 3] {
    let wide = |transfer, dynamic_range| ColorMetadata {
        primaries: ColorPrimaries::Bt2020,
        transfer,
        matrix: ColorMatrix::Bt2020Ncl,
        range: ColorRange::Limited,
        dynamic_range,
    };
    [
        (
            "BT.2020 SDR",
            wide(TransferFunction::Bt709, DynamicRange::Sdr),
        ),
        ("BT.2020 PQ", wide(TransferFunction::Pq, DynamicRange::Hdr)),
        (
            "BT.2020 HLG",
            wide(TransferFunction::Hlg, DynamicRange::Hdr),
        ),
    ]
}

fn first_codes(
    layout: alpha2_media::PixelLayout,
    fill: impl FnOnce(&mut [PlaneTarget<'_>]) -> Result<(), RenderError>,
) -> Option<[u16; 3]> {
    let shapes = layout.planes(8, 4);
    let mut planes = shapes
        .iter()
        .map(|&(width, rows, sample)| vec![0_u8; (width * sample * rows) as usize])
        .collect::<Vec<_>>();
    let mut targets = planes
        .iter_mut()
        .zip(&shapes)
        .map(|(plane, &(width, _, sample))| PlaneTarget::new(plane, (width * sample) as usize))
        .collect::<Vec<_>>();
    fill(&mut targets).ok()?;
    drop(targets);
    let wide = shapes[0].2 == 2;
    Some([0, 1, 2].map(|plane| {
        if wide {
            u16::from_le_bytes([planes[plane][0], planes[plane][1]])
        } else {
            u16::from(planes[plane][0])
        }
    }))
}

const TEN_BIT_444: alpha2_media::PixelLayout = alpha2_media::PixelLayout {
    chroma: alpha2_media::Chroma::Yuv444,
    bit_depth: alpha2_media::BitDepth::Ten,
    alpha: false,
    planes: alpha2_media::PlaneLayout::Planar,
};

#[test]
fn gpu_planes_read_back_as_the_picture_under_the_tag_they_were_packed_for() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(8, 4).expect("even size");
    let [red, green, blue] = TAGGED_PATCH.map(|code| f64::from(code) / 255.0);
    let target = renderer
        .render_solid(size, Color::rgba(red, green, blue, 1.0))
        .expect("solid target");
    let eight_bit = |color: ColorMetadata| {
        let planes = renderer
            .begin_yuv420p_readback(&target, centred(color))
            .ok()?
            .wait()
            .expect("an accepted readback maps");
        Some(read_back_as(
            color,
            [planes.y[0], planes.u[0], planes.v[0]].map(u16::from),
            8,
        ))
    };
    let ten_bit = |color: ColorMetadata| {
        let readback = renderer
            .begin_layout_readback(&target, centred(color), TEN_BIT_444)
            .ok()?;
        readback.wait_ready().expect("an accepted readback maps");
        let codes = first_codes(TEN_BIT_444, |targets| readback.finish_into_planes(targets))?;
        Some(read_back_as(color, codes, 10))
    };
    for color in tags_the_pack_follows() {
        let back = eight_bit(color).expect("an SDR tag over BT.709 primaries packs");
        assert!(returns_the_patch(back), "{color:?}: {back:?}");
    }
    for (name, color) in tags_past_matrix_and_range() {
        for (path, back) in [
            ("8-bit 4:2:0", eight_bit(color)),
            ("texels", ten_bit(color)),
        ] {
            if let Some(back) = back {
                assert!(
                    returns_the_patch(back),
                    "{name}, {path}: {TAGGED_PATCH:?} was packed and tagged {color:?}, which \
                     reads back as {back:?}"
                );
            }
        }
    }
}

#[test]
fn cpu_planes_read_back_as_the_picture_under_the_tag_they_were_packed_for() {
    let renderer = crate::CpuRenderer::new(2);
    let size = RenderSize::new(8, 4).expect("even size");
    let pixels = [TAGGED_PATCH[0], TAGGED_PATCH[1], TAGGED_PATCH[2], 255].repeat(32);
    let picture = std::sync::Arc::new(
        crate::CpuImage::from_premultiplied_rgba8(size, &pixels).expect("picture"),
    );
    let source = crate::CpuSource::image(picture.clone());
    let eight_bit = |color: ColorMetadata| {
        let mut graph = RenderGraph::new(size);
        let node = graph.add_source(SourceView::cpu(&source));
        let node = graph
            .add_composite(vec![GraphLayer {
                source: node,
                visual: visual([1.0, 1.0], 1.0),
                blend_mode: BlendMode::Normal,
            }])
            .expect("composite");
        graph.set_output(node).expect("output");
        let (mut y, mut u, mut v) = (vec![0_u8; 32], vec![0_u8; 8], vec![0_u8; 8]);
        renderer
            .render_graph_into_yuv420p(
                &graph,
                centred(color),
                &mut Yuv420pTargets {
                    y: PlaneTarget::new(&mut y, 8),
                    u: PlaneTarget::new(&mut u, 4),
                    v: PlaneTarget::new(&mut v, 4),
                },
            )
            .ok()?;
        Some(read_back_as(color, [y[0], u[0], v[0]].map(u16::from), 8))
    };
    let ten_bit = |color: ColorMetadata| {
        let codes = first_codes(TEN_BIT_444, |targets| {
            renderer.pack_image(&picture, centred(color), TEN_BIT_444, targets)
        })?;
        Some(read_back_as(color, codes, 10))
    };
    for color in tags_the_pack_follows() {
        let back = eight_bit(color).expect("an SDR tag over BT.709 primaries packs");
        assert!(returns_the_patch(back), "{color:?}: {back:?}");
    }
    for (name, color) in tags_past_matrix_and_range() {
        for (path, back) in [
            ("8-bit 4:2:0", eight_bit(color)),
            ("texels", ten_bit(color)),
        ] {
            if let Some(back) = back {
                assert!(
                    returns_the_patch(back),
                    "{name}, {path}: {TAGGED_PATCH:?} was packed and tagged {color:?}, which \
                     reads back as {back:?}"
                );
            }
        }
    }
}

fn varied_halves(size: RenderSize) -> Vec<[u16; 4]> {
    let mut state = 0x9e37_79b9_u32;
    let mut unit = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        f32::from(u16::try_from(state >> 16).unwrap_or(0)) / 65_535.0
    };
    (0..size.width * size.height)
        .map(|index| {
            let alpha = match index % 5 {
                0 => 0.0,
                1 | 2 => 1.0,
                _ => unit(),
            };
            let [red, green, blue] = [unit(), unit(), unit()];
            [red, green, blue, 1.0].map(|value| crate::cpu::half::store_nearest(value * alpha))
        })
        .collect()
}

fn plane_codes(
    layout: alpha2_media::PixelLayout,
    size: RenderSize,
    fill: impl FnOnce(&mut [PlaneTarget<'_>]) -> Result<(), RenderError>,
) -> Vec<Vec<u16>> {
    let shapes = layout.planes(size.width, size.height);
    let mut planes = shapes
        .iter()
        .map(|&(width, rows, sample)| vec![0_u8; (width * sample * rows) as usize])
        .collect::<Vec<_>>();
    let mut targets = planes
        .iter_mut()
        .zip(&shapes)
        .map(|(plane, &(width, _, sample))| PlaneTarget::new(plane, (width * sample) as usize))
        .collect::<Vec<_>>();
    fill(&mut targets).expect("packs");
    drop(targets);
    let shift = if layout.planes == alpha2_media::PlaneLayout::P010 {
        6
    } else {
        0
    };
    planes
        .iter()
        .zip(&shapes)
        .map(|(plane, &(_, _, sample))| {
            if sample == 1 {
                plane.iter().map(|&code| u16::from(code)).collect()
            } else {
                plane
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_le_bytes(*pair) >> shift)
                    .collect()
            }
        })
        .collect()
}

#[test]
fn the_gpu_layout_pack_writes_the_cpu_packs_codes_but_at_rounding_ties() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(64, 36).expect("size");
    let texels = varied_halves(size);
    let upload = renderer
        .upload_linear_rgba16f(size, texels.as_flattened())
        .expect("upload");
    let target = crate::RenderedTexture::owned(
        size,
        wgpu::TextureFormat::Rgba16Float,
        upload.texture().clone(),
    );
    let row = |y: usize, out: &mut [[f32; 4]]| {
        let line = &texels[y * size.width as usize..][..out.len()];
        for (value, bits) in out.iter_mut().zip(line) {
            *value = crate::cpu::half::load4(*bits);
        }
    };
    let picture = crate::layout_pack::Picture {
        width: size.width as usize,
        height: size.height as usize,
        row: &row,
    };
    let full_bt601 = ColorMetadata {
        matrix: ColorMatrix::Bt601,
        range: ColorRange::Full,
        ..ColorMetadata::EXPORT
    };
    for name in [
        "yuva420p",
        "yuv420p10le",
        "p010le",
        "yuv422p10le",
        "yuva444p10le",
    ] {
        let layout = alpha2_media::PixelLayout::from_ffmpeg_name(name).expect("layout");
        for color in [ColorMetadata::EXPORT, full_bt601] {
            for siting in [
                ChromaLocation::Center,
                ChromaLocation::Left,
                ChromaLocation::TopLeft,
            ] {
                let encoding = alpha2_media::YuvEncoding::new(color, siting);
                let readback = renderer
                    .begin_layout_readback(&target, encoding, layout)
                    .expect("a GPU layout pack");
                readback.wait_ready().expect("maps");
                let device =
                    plane_codes(layout, size, |targets| readback.finish_into_planes(targets));
                let host = plane_codes(layout, size, |targets| {
                    crate::layout_pack::pack_with(
                        &picture,
                        encoding,
                        layout,
                        targets,
                        &crate::CpuRenderer::new(1).workers,
                    )
                });
                for (plane, (device, host)) in device.iter().zip(&host).enumerate() {
                    let differing = device.iter().zip(host).filter(|(a, b)| a != b).count();
                    let largest = device
                        .iter()
                        .zip(host)
                        .map(|(a, b)| a.abs_diff(*b))
                        .max()
                        .unwrap_or(0);
                    // A device's FMA contraction and division may round a tie the other way.
                    assert!(
                        largest <= 1 && differing * 100 <= device.len(),
                        "{name} {color:?} {siting:?} plane {plane}: {differing} of {} codes \
                         differ from the CPU pack's, by up to {largest}",
                        device.len()
                    );
                }
            }
        }
    }
}

fn ten_bit_planes(
    context: &GpuContext,
    planes: [&wgpu::Texture; 2],
    mut encoder: wgpu::CommandEncoder,
) -> [Vec<u8>; 2] {
    let bytes = planes[0].width() * 2;
    let row = bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffers = planes.map(|plane| {
        let rows = plane.height();
        let buffer = nv12_test_readback(context, "ten-bit plane readback", row, rows);
        encoder.copy_texture_to_buffer(
            plane.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(rows),
                },
            },
            plane.size(),
        );
        (buffer, rows)
    });
    context.submit([encoder.finish()]);
    buffers.map(|(buffer, rows)| unpad_rows(context, &buffer, row, bytes, rows))
}

fn ten_bit_readback(readback: crate::Yuv420pReadback, size: RenderSize) -> [Vec<u8>; 2] {
    readback.wait_ready().expect("maps");
    let row = (size.width * 2) as usize;
    let mut bytes = [size.height, size.height / 2].map(|rows| vec![0_u8; row * rows as usize]);
    let mut targets = bytes
        .iter_mut()
        .map(|plane| PlaneTarget::new(plane, row))
        .collect::<Vec<_>>();
    readback.finish_into_planes(&mut targets).expect("reads");
    drop(targets);
    bytes
}

#[test]
fn a_ten_bit_frame_in_place_is_the_readback_bit_for_bit() {
    let _lock = gpu_test_lock();
    let context = gpu();
    let renderer = Renderer::new(context.clone());
    let size = RenderSize::new(66, 34).expect("size");
    let chroma_size = RenderSize::new(33, 17).expect("size");
    let texels = varied_halves(size);
    let upload = renderer
        .upload_linear_rgba16f(size, texels.as_flattened())
        .expect("upload");
    let target = crate::RenderedTexture::owned(
        size,
        wgpu::TextureFormat::Rgba16Float,
        upload.texture().clone(),
    );
    let mut graph = RenderGraph::new(size);
    let node = graph.add_source(SourceView::from_wgpu(target.view()));
    let output = graph
        .add_composite(vec![GraphLayer {
            source: node,
            visual: visual([1.0, 1.0], 0.75),
            blend_mode: BlendMode::Normal,
        }])
        .expect("dependency exists");
    graph.set_output(output).expect("output exists");
    let layout = alpha2_media::PixelLayout::from_ffmpeg_name("p010le").expect("layout");
    let encoding = centred(ColorMetadata::EXPORT);
    let luma = nv12_test_plane(&context, "luma", size, wgpu::TextureFormat::R16Uint);
    let chroma = nv12_test_plane(
        &context,
        "chroma",
        chroma_size,
        wgpu::TextureFormat::Rg16Uint,
    );
    let views =
        [&luma, &chroma].map(|plane| plane.create_view(&wgpu::TextureViewDescriptor::default()));
    let planes = crate::Nv12PlaneTargets {
        luma: &views[0],
        chroma: &views[1],
    };
    let in_place = |encoder| ten_bit_planes(&context, [&luma, &chroma], encoder);
    let read_back = |readback| ten_bit_readback(readback, size);
    let fresh = || {
        context
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default())
    };

    let mut encoder = fresh();
    let pack = renderer
        .encode_nv12_pack(&target, planes, encoding, &mut encoder)
        .expect("packs");
    let packed = in_place(encoder);
    drop(pack);
    let expected = read_back(
        renderer
            .begin_layout_readback(&target, encoding, layout)
            .expect("a layout readback"),
    );
    assert!(packed == expected, "the pack alone differs");
    assert!(expected.iter().flatten().any(|byte| *byte != 0));

    if renderer.intermediate_format() == wgpu::TextureFormat::Rgba16Float {
        renderer
            .render_graph_nv12_timed(
                &graph,
                &[],
                planes,
                encoding,
                &mut crate::FrameSubmitTimings::default(),
            )
            .expect("the frame renders in place");
        let drawn = in_place(fresh());
        let expected = read_back(
            renderer
                .render_graph_layout_readback(&graph, &[], encoding, layout, None)
                .expect("the frame renders"),
        );
        assert!(drawn == expected, "a drawn frame differs");
    }
}

#[test]
fn ten_bit_targets_take_only_a_half_float_picture_and_matching_planes() {
    let _lock = gpu_test_lock();
    let context = gpu();
    let renderer = Renderer::new(context.clone());
    let size = RenderSize::new(8, 4).expect("size");
    let half = RenderSize::new(4, 2).expect("size");
    let view = |size, format| {
        nv12_test_plane(&context, "plane", size, format)
            .create_view(&wgpu::TextureViewDescriptor::default())
    };
    let ten = view(size, wgpu::TextureFormat::R16Uint);
    let ten_chroma = view(half, wgpu::TextureFormat::Rg16Uint);
    let eight = view(size, wgpu::TextureFormat::R8Unorm);
    let eight_chroma = view(half, wgpu::TextureFormat::Rg8Unorm);
    let picture = |format| {
        crate::RenderedTexture::owned(
            size,
            format,
            context.device().create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: size.width,
                    height: size.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            }),
        )
    };
    let float = picture(wgpu::TextureFormat::Rgba16Float);
    let bytes = picture(wgpu::TextureFormat::Rgba8Unorm);
    let pack = |target, luma, chroma| {
        let mut encoder = context
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        renderer
            .encode_nv12_pack(
                target,
                crate::Nv12PlaneTargets { luma, chroma },
                centred(ColorMetadata::EXPORT),
                &mut encoder,
            )
            .map(drop)
    };
    pack(&float, &ten, &ten_chroma).expect("packs");
    for (luma, chroma) in [(&ten, &eight_chroma), (&eight, &ten_chroma)] {
        let mixed = pack(&float, luma, chroma);
        assert!(
            matches!(mixed, Err(RenderError::InvalidPlaneTarget)),
            "{mixed:?}"
        );
    }
    let shallow = pack(&bytes, &ten, &ten_chroma);
    assert!(
        matches!(
            shallow,
            Err(RenderError::TextureReadback(
                crate::ReadbackFailure::UnsupportedTarget
            ))
        ),
        "{shallow:?}"
    );
    let gray = [128_u8; 8];
    let plane = |stride| crate::SourcePlane {
        bytes: &gray,
        stride,
    };
    let repacked = renderer.repack_nv12_timed(
        crate::RepackSource::Cpu(i420([plane(4), plane(2), plane(2)], 1.0)),
        alpha2_media::Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 2,
        },
        crate::Nv12PlaneTargets {
            luma: &view(half, wgpu::TextureFormat::R16Uint),
            chroma: &view(
                RenderSize::new(2, 1).expect("size"),
                wgpu::TextureFormat::Rg16Uint,
            ),
        },
        &mut crate::FrameSubmitTimings::default(),
    );
    assert!(
        matches!(repacked, Err(RenderError::InvalidPlaneTarget)),
        "{repacked:?}"
    );
}
