//! The `Metal` interop on real `IOSurface`-backed pixel buffers.
//!
//! No `VideoToolbox` session is needed: tests build the `CoreVideo` buffers a decoder or the
//! encoder pool would hand over, with known samples. Without a `Metal` device each test skips,
//! recorded as the `metal` capability.

use std::ffi::c_void;
#[cfg(all(target_os = "macos", feature = "hwdevice"))]
use std::sync::Arc;

#[cfg(all(target_os = "macos", feature = "hwdevice"))]
use alpha2_ffmpeg_bridge::{BridgeError, VideoToolboxFrameLease};
#[cfg(all(target_os = "macos", feature = "hwdevice"))]
use rsmpeg::avutil::AVFrame;
#[cfg(all(target_os = "macos", feature = "hwdevice"))]
use rsmpeg::ffi;

use super::*;

type CFTypeRef = *const c_void;
type CVPixelBufferRef = *mut c_void;

const NV12_VIDEO: u32 = u32::from_be_bytes(*b"420v");
const NV12_FULL: u32 = u32::from_be_bytes(*b"420f");
const BGRA: u32 = u32::from_be_bytes(*b"BGRA");
const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;
const K_CV_ATTACHMENT_MODE_SHOULD_PROPAGATE: u32 = 1;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const u8,
        value_callbacks: *const u8,
    ) -> CFTypeRef;
    fn CFNumberCreate(allocator: CFTypeRef, kind: isize, value: *const c_void) -> CFTypeRef;
    fn CFRelease(object: CFTypeRef);
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferIOSurfacePropertiesKey: CFTypeRef;
    static kCVImageBufferCleanApertureKey: CFTypeRef;
    static kCVImageBufferCleanApertureWidthKey: CFTypeRef;
    static kCVImageBufferCleanApertureHeightKey: CFTypeRef;
    static kCVImageBufferCleanApertureHorizontalOffsetKey: CFTypeRef;
    static kCVImageBufferCleanApertureVerticalOffsetKey: CFTypeRef;
    fn CVPixelBufferCreate(
        allocator: CFTypeRef,
        width: usize,
        height: usize,
        format: u32,
        attributes: CFTypeRef,
        output: *mut CVPixelBufferRef,
    ) -> i32;
    fn CVPixelBufferRelease(buffer: CVPixelBufferRef);
    fn CVPixelBufferLockBaseAddress(buffer: CVPixelBufferRef, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: CVPixelBufferRef, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddressOfPlane(buffer: CVPixelBufferRef, plane: usize) -> *mut u8;
    fn CVPixelBufferGetBytesPerRowOfPlane(buffer: CVPixelBufferRef, plane: usize) -> usize;
    fn CVBufferSetAttachment(buffer: CVPixelBufferRef, key: CFTypeRef, value: CFTypeRef, mode: u32);
}

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    fn IOSurfaceLookup(id: u32) -> CFTypeRef;
    fn IOSurfaceGetWidth(surface: CFTypeRef) -> usize;
    fn IOSurfaceGetHeight(surface: CFTypeRef) -> usize;
}

/// The renderer's `Metal` device as the host shares it, or `None` (a recorded skip).
fn shared_context() -> Option<SharedMetalContext> {
    shared_context_without(wgpu::Features::empty())
}

/// [`shared_context`] on a device opened without the optional features in `withheld`.
fn shared_context_without(withheld: wgpu::Features) -> Option<SharedMetalContext> {
    alpha2_gpu::validation_log::install_unless_off();
    let made = pollster::block_on(alpha2_gpu::GpuContext::request_product_with(
        &alpha2_gpu::ProductRequest {
            withheld,
            ..alpha2_gpu::ProductRequest::default()
        },
    ))
    .map_err(|error| format!("{error:?}"))
    .and_then(|gpu| SharedMetalContext::from_gpu(gpu).map_err(|error| error.to_string()));
    alpha2_test_support::available!(
        alpha2_test_support::Capability::Metal,
        made.map_err(|error| format!("no Metal device ({error})"))
    )
}

struct PixelBuffer(CVPixelBufferRef);

// SAFETY: CoreVideo pixel buffers are reference counted thread-safely, and the tests write one
// only while nothing samples it.
unsafe impl Send for PixelBuffer {}
// SAFETY: shared references never touch the buffer.
unsafe impl Sync for PixelBuffer {}

impl Drop for PixelBuffer {
    fn drop(&mut self) {
        // SAFETY: the +1 reference from CVPixelBufferCreate, released once.
        unsafe { CVPixelBufferRelease(self.0) };
    }
}

fn dictionary(entries: &[(CFTypeRef, CFTypeRef)]) -> CFTypeRef {
    let (keys, values): (Vec<_>, Vec<_>) = entries.iter().copied().unzip();
    // SAFETY: the arrays hold `count` live CF objects, and the callbacks are CoreFoundation's own.
    unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            isize::try_from(entries.len()).expect("count"),
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        )
    }
}

fn number(value: f64) -> CFTypeRef {
    // SAFETY: `value` is a live f64 for the call.
    unsafe {
        CFNumberCreate(
            std::ptr::null(),
            K_CF_NUMBER_FLOAT64_TYPE,
            (&raw const value).cast(),
        )
    }
}

/// A new pixel buffer, `IOSurface`-backed when `io_surface` is set, as decoders and the
/// encoder pool make them.
fn pixel_buffer(width: usize, height: usize, format: u32, io_surface: bool) -> PixelBuffer {
    let empty = dictionary(&[]);
    // SAFETY: CoreVideo's exported key.
    let key = unsafe { kCVPixelBufferIOSurfacePropertiesKey };
    let attributes = if io_surface {
        dictionary(&[(key, empty)])
    } else {
        dictionary(&[])
    };
    let mut buffer = std::ptr::null_mut();
    // SAFETY: `attributes` is a live dictionary and `buffer` is writable.
    let status = unsafe {
        CVPixelBufferCreate(
            std::ptr::null(),
            width,
            height,
            format,
            attributes,
            &raw mut buffer,
        )
    };
    // SAFETY: both are +1 references this function made.
    unsafe {
        CFRelease(attributes);
        CFRelease(empty);
    }
    assert_eq!(status, 0, "CVPixelBufferCreate {width}x{height}");
    assert!(!buffer.is_null());
    PixelBuffer(buffer)
}

/// Sets the buffer's clean aperture: `size`, centred, then moved by `offset`.
fn set_clean_aperture(buffer: &PixelBuffer, size: (f64, f64), offset: (f64, f64)) {
    let values = [size.0, size.1, offset.0, offset.1].map(number);
    // SAFETY: CoreVideo's exported keys.
    let keys = unsafe {
        [
            kCVImageBufferCleanApertureWidthKey,
            kCVImageBufferCleanApertureHeightKey,
            kCVImageBufferCleanApertureHorizontalOffsetKey,
            kCVImageBufferCleanApertureVerticalOffsetKey,
        ]
    };
    let aperture = dictionary(&[
        (keys[0], values[0]),
        (keys[1], values[1]),
        (keys[2], values[2]),
        (keys[3], values[3]),
    ]);
    // SAFETY: a live buffer and dictionary; the attachment retains the dictionary, and every +1
    // reference made here is released once.
    unsafe {
        CVBufferSetAttachment(
            buffer.0,
            kCVImageBufferCleanApertureKey,
            aperture,
            K_CV_ATTACHMENT_MODE_SHOULD_PROPAGATE,
        );
        CFRelease(aperture);
        for value in values {
            CFRelease(value);
        }
    }
}

fn with_planes<T>(
    buffer: &PixelBuffer,
    mut access: impl FnMut(usize, &mut [u8], usize) -> T,
) -> Vec<T> {
    // SAFETY: a live buffer; it stays locked until the matching unlock below.
    assert_eq!(unsafe { CVPixelBufferLockBaseAddress(buffer.0, 0) }, 0);
    let mut results = Vec::new();
    for plane in 0..2 {
        // SAFETY: the buffer is locked, so the plane's base address and row length describe
        // `rows` rows of its memory.
        let (base, stride) = unsafe {
            (
                CVPixelBufferGetBaseAddressOfPlane(buffer.0, plane),
                CVPixelBufferGetBytesPerRowOfPlane(buffer.0, plane),
            )
        };
        let mut info = MetalFrameInfo::default();
        // SAFETY: a live buffer and a writable output.
        let _ = unsafe { alpha2_native_gpu_metal_frame_info(buffer.0, &raw mut info) };
        let rows = info.plane_height[plane] as usize;
        // SAFETY: as above.
        let bytes = unsafe { std::slice::from_raw_parts_mut(base, stride * rows) };
        results.push(access(plane, bytes, stride));
    }
    // SAFETY: locked above.
    assert_eq!(unsafe { CVPixelBufferUnlockBaseAddress(buffer.0, 0) }, 0);
    results
}

fn code(plane: usize, channel: usize, x: usize, y: usize) -> u16 {
    let value = 16 + plane * 61 + channel * 37 + x * 3 + y * 5;
    u16::try_from(value % 220).expect("code") + 16
}

/// Writes [`code`] into every sample: 8-bit bytes, or left-aligned little-endian 16-bit at
/// 10 bits.
fn fill(buffer: &PixelBuffer, ten_bit: bool) {
    with_planes(buffer, |plane, bytes, stride| {
        let channels = if plane == 0 { 1 } else { 2 };
        let sample = if ten_bit { 2 } else { 1 };
        for (y, row) in bytes.chunks_mut(stride).enumerate() {
            for (index, slot) in row.chunks_mut(sample).enumerate() {
                let (x, channel) = (index / channels, index % channels);
                let value = code(plane, channel, x, y);
                if ten_bit {
                    slot.copy_from_slice(&((value * 4) << 6).to_le_bytes()[..slot.len()]);
                } else {
                    slot[0] = u8::try_from(value).expect("8-bit code");
                }
            }
        }
    });
}

/// An `AV_PIX_FMT_VIDEOTOOLBOX` frame holding `buffer`, as a decoder or encoder pool hands it
/// over.
#[cfg(all(target_os = "macos", feature = "hwdevice"))]
fn frame(buffer: PixelBuffer, width: i32, height: i32) -> AVFrame {
    unsafe extern "C" fn release(_: *mut c_void, data: *mut u8) {
        // SAFETY: `data` is the pixel buffer whose reference the frame took.
        unsafe { CVPixelBufferRelease(data.cast()) };
    }
    let mut frame = AVFrame::new();
    let raw = frame.as_mut_ptr();
    let pointer = buffer.0;
    std::mem::forget(buffer);
    // SAFETY: a fresh frame whose first buffer now owns the pixel buffer reference and releases
    // it with the frame.
    unsafe {
        (*raw).format = ffi::AV_PIX_FMT_VIDEOTOOLBOX;
        (*raw).width = width;
        (*raw).height = height;
        (*raw).data[3] = pointer.cast();
        (*raw).buf[0] =
            ffi::av_buffer_create(pointer.cast(), 1, Some(release), std::ptr::null_mut(), 0);
        assert!(!(*raw).buf[0].is_null());
    }
    frame
}

const SAMPLE_SHADER: &str = "
@group(0) @binding(0) var plane: texture_2d<f32>;
@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - 1.0, 0.0, 1.0);
}
@fragment
fn fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return textureLoad(plane, vec2<u32>(position.xy), 0);
}
";

fn sample_pipeline(device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("sample plane"),
        source: wgpu::ShaderSource::Wgsl(SAMPLE_SHADER.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("sample plane"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(format.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Every texel of `view` as the renderer's shaders read it (red and green), copied by a draw
/// because the renderer's device has no compute limits.
fn sample(
    context: &SharedMetalContext,
    view: &wgpu::TextureView,
    size: (u32, u32),
) -> Vec<[f32; 2]> {
    let device = context.gpu.device();
    let format = wgpu::TextureFormat::Rgba32Float;
    let pipeline = sample_pipeline(device, format);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("sampled plane"),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let row = size.0 * 16;
    let padded = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("sampled plane read"),
        size: u64::from(padded * size.1),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("sample plane"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(view),
        }],
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("sample plane"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: None,
            },
        },
        target.size(),
    );
    let submitted = context.gpu.submit([encoder.finish()]);
    context
        .gpu
        .map_async(&read.slice(..), wgpu::MapMode::Read, |result| {
            result.expect("map");
        });
    context
        .gpu
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submitted),
            timeout: Some(std::time::Duration::from_secs(10)),
        })
        .expect("the sampling pass finishes");
    let mapped = read.slice(..).get_mapped_range().expect("mapped");
    mapped
        .chunks(padded as usize)
        .flat_map(|line| line[..row as usize].as_chunks::<16>().0)
        .map(|texel| {
            let channel =
                |at: usize| f32::from_le_bytes(texel[at..at + 4].try_into().expect("f32"));
            [channel(0), channel(4)]
        })
        .collect()
}

/// Runs `test` inside a validation error scope on `context`'s device. `wgpu-hal` log output is
/// reported or fails the test, per `ALPHA2_VALIDATION_LOG`.
fn validated<T>(context: &SharedMetalContext, test: impl FnOnce() -> T) -> T {
    let _turn = alpha2_gpu::validation_log::TestTurn::new(());
    let scope = context
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let result = test();
    if let Some(error) = pollster::block_on(scope.pop()) {
        panic!("validation error: {error}");
    }
    result
}

fn import(
    context: &SharedMetalContext,
    buffer: PixelBuffer,
) -> Result<ImportedMetalFrame, MetalImportError> {
    let raw = buffer.0;
    // SAFETY: the owner keeps the buffer alive, and nothing writes it while imported.
    unsafe { context.import_pixel_buffer(raw, Box::new(buffer)) }
}

#[test]
fn a_decoded_surface_imports_as_the_planes_it_holds_at_either_depth() {
    let Some(context) = shared_context() else {
        return;
    };
    let (width, height) = (64_u32, 32_u32);
    let mut formats = vec![(NV12_VIDEO, false), (NV12_FULL, false)];
    if context.supports_ten_bit() {
        formats.extend([
            (PIXEL_FORMAT_420_10_VIDEO_RANGE, true),
            (PIXEL_FORMAT_420_10_FULL_RANGE, true),
        ]);
    } else {
        eprintln!("note: this device has no 16-bit norm planes; 10-bit imports are refused");
    }
    for (format, ten_bit) in formats {
        let name = String::from_utf8_lossy(&format.to_be_bytes()).into_owned();
        let buffer = pixel_buffer(width as usize, height as usize, format, true);
        fill(&buffer, ten_bit);
        validated(&context, || {
            let imported =
                import(&context, buffer).unwrap_or_else(|error| panic!("{name}: {error}"));
            let layout = if ten_bit {
                NativePlaneLayout::P010
            } else {
                NativePlaneLayout::Nv12
            };
            assert_eq!(imported.layout, layout, "{name}");
            assert_eq!(imported.visible_rect, [0, 0, width, height], "{name}");
            assert_eq!(imported.coded_size, [width, height], "{name}");
            // A 10-bit code is left-aligned in its 16-bit container: code << 8, as a fraction of
            // 65535.
            let full = if ten_bit { 65535.0 / 256.0 } else { 255.0 };
            for (plane, view, size, channels) in [
                (0, &imported.y, (width, height), 1),
                (1, &imported.uv, (width / 2, height / 2), 2),
            ] {
                let texels = sample(&context, view, size);
                for (index, texel) in texels.iter().enumerate() {
                    let (x, y) = (index % size.0 as usize, index / size.0 as usize);
                    for (channel, sampled) in texel.iter().take(channels).enumerate() {
                        let expected = f32::from(code(plane, channel, x, y));
                        let seen = sampled * full;
                        assert!(
                            (seen - expected).abs() < 0.05,
                            "{name} plane {plane} ({x}, {y}) channel {channel}: sampled {seen}, wrote {expected}"
                        );
                    }
                }
            }
        });
    }
}

#[test]
fn a_ten_bit_surface_is_refused_on_a_device_without_sixteen_bit_planes() {
    // Every Apple GPU has 16-bit normalized textures, so withhold them to reach the refusal.
    let Some(context) = shared_context_without(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM) else {
        return;
    };
    assert!(
        !context.supports_ten_bit(),
        "a device without 16-bit textures imports 10-bit planes"
    );
    let buffer = pixel_buffer(64, 32, PIXEL_FORMAT_420_10_VIDEO_RANGE, true);
    let error = import(&context, buffer).expect_err("refused");
    assert!(error.to_string().contains("16-bit"), "{error}");
}

#[test]
fn only_an_iosurface_backed_four_two_zero_buffer_imports() {
    let Some(context) = shared_context() else {
        return;
    };
    for (name, buffer, described) in [
        (
            "BGRA",
            pixel_buffer(64, 32, BGRA, true),
            "BGRA (64x32, 0 planes) is not an IOSurface-backed 4:2:0 buffer: pixel format is not \
             420v/420f/x420/xf20",
        ),
        (
            "420v without an IOSurface",
            pixel_buffer(64, 32, NV12_VIDEO, false),
            "420v (64x32, 2 planes) is not an IOSurface-backed 4:2:0 buffer: no IOSurface",
        ),
    ] {
        let error = import(&context, buffer).expect_err(name);
        assert_eq!(error.to_string(), described, "{name}");
    }
}

#[test]
fn the_visible_rectangle_is_the_clean_aperture_inside_the_buffer() {
    let Some(context) = shared_context() else {
        return;
    };
    let (width, height) = (64_u32, 32_u32);
    for (name, size, offset, expected) in [
        ("none", None, (0.0, 0.0), [0, 0, 64, 32]),
        ("centred", Some((60.0, 28.0)), (0.0, 0.0), [2, 2, 60, 28]),
        (
            "moved right",
            Some((60.0, 28.0)),
            (2.0, 0.0),
            [4, 2, 60, 28],
        ),
        // Larger than the buffer: the whole buffer is shown.
        ("too wide", Some((80.0, 28.0)), (0.0, 0.0), [0, 0, 64, 32]),
        (
            "off the right edge",
            Some((60.0, 28.0)),
            (4.0, 0.0),
            [0, 0, 64, 32],
        ),
        // Fractional edges at 0.5 and 64.0 round independently, staying inside the buffer.
        (
            "fractional",
            Some((63.5, 32.0)),
            (0.25, 0.0),
            [1, 0, 63, 32],
        ),
        (
            "fractional inside",
            Some((63.5, 32.0)),
            (0.0, 0.0),
            [0, 0, 64, 32],
        ),
    ] {
        let buffer = pixel_buffer(width as usize, height as usize, NV12_VIDEO, true);
        if let Some(size) = size {
            set_clean_aperture(&buffer, size, offset);
        }
        let imported = import(&context, buffer).unwrap_or_else(|error| panic!("{name}: {error}"));
        let [x, y, visible_width, visible_height] = imported.visible_rect;
        assert!(
            x + visible_width <= width && y + visible_height <= height,
            "{name}: {:?} is outside the {width}x{height} buffer",
            imported.visible_rect
        );
        assert_eq!(imported.visible_rect, expected, "{name}");
    }
}

/// Clears the encoder planes to `luma` and `chroma`, as the NV12 pack writes them, and waits.
fn clear_planes(
    context: &SharedMetalContext,
    planes: &MetalEncoderPlanes,
    luma: f64,
    chroma: (f64, f64),
) {
    let device = context.gpu.device();
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    for (texture, color) in [
        (
            &planes.luma,
            wgpu::Color {
                r: luma,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
        ),
        (
            &planes.chroma,
            wgpu::Color {
                r: chroma.0,
                g: chroma.1,
                b: 0.0,
                a: 1.0,
            },
        ),
    ] {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("encoder plane"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(color),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }
    let submitted = context.gpu.submit([encoder.finish()]);
    context
        .gpu
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submitted),
            timeout: Some(std::time::Duration::from_secs(10)),
        })
        .expect("the render finishes");
}

#[test]
fn a_render_into_the_encoder_planes_is_what_the_pixel_buffer_holds() {
    let Some(context) = shared_context() else {
        return;
    };
    // The second size has an odd-sized chroma plane.
    for (width, height) in [(64_usize, 32_usize), (66, 34)] {
        let kept = pixel_buffer(width, height, NV12_VIDEO, true);
        validated(&context, || {
            // SAFETY: `kept` is a live buffer for the call.
            let planes = unsafe { context.pixel_buffer_planes(kept.0) }.expect("encoder planes");
            let extent = |value: usize| u32::try_from(value).expect("extent");
            assert_eq!(
                (planes.luma.width(), planes.luma.height()),
                (extent(width), extent(height))
            );
            assert_eq!(
                (planes.chroma.width(), planes.chroma.height()),
                (extent(width.div_ceil(2)), extent(height.div_ceil(2)))
            );
            assert_eq!(planes.luma.format(), wgpu::TextureFormat::R8Unorm);
            assert_eq!(planes.chroma.format(), wgpu::TextureFormat::Rg8Unorm);
            clear_planes(
                &context,
                &planes,
                64.0 / 255.0,
                (128.0 / 255.0, 192.0 / 255.0),
            );
        });
        let mismatches = with_planes(&kept, |plane, bytes, stride| {
            let (columns, rows, expected): (usize, usize, &[u8]) = if plane == 0 {
                (width, height, &[64])
            } else {
                (width.div_ceil(2), height.div_ceil(2), &[128, 192])
            };
            bytes
                .chunks(stride)
                .take(rows)
                .flat_map(|row| row[..columns * expected.len()].chunks(expected.len()))
                .filter(|sample| *sample != expected)
                .count()
        });
        assert_eq!(
            mismatches,
            [0, 0],
            "{width}x{height}: samples the render did not write"
        );
    }
}

#[test]
fn a_render_into_ten_bit_encoder_planes_is_what_the_pixel_buffer_holds() {
    let Some(context) = shared_context() else {
        return;
    };
    for (width, height) in [(64_usize, 32_usize), (66, 34)] {
        for [luma, u, v] in [[64_u16, 512, 960], [1023, 0, 1], [0, 1023, 511]] {
            let kept = pixel_buffer(width, height, PIXEL_FORMAT_420_10_VIDEO_RANGE, true);
            validated(&context, || {
                // SAFETY: `kept` is a live buffer for the call.
                let planes =
                    unsafe { context.pixel_buffer_planes(kept.0) }.expect("encoder planes");
                assert_eq!(planes.luma.format(), wgpu::TextureFormat::R16Uint);
                assert_eq!(planes.chroma.format(), wgpu::TextureFormat::Rg16Uint);
                let stored = |code: u16| f64::from(code << 6);
                clear_planes(&context, &planes, stored(luma), (stored(u), stored(v)));
            });
            let mismatches = with_planes(&kept, |plane, bytes, stride| {
                let (columns, rows, expected) = if plane == 0 {
                    (width, height, vec![luma])
                } else {
                    (width.div_ceil(2), height.div_ceil(2), vec![u, v])
                };
                let expected = expected
                    .iter()
                    .flat_map(|code| (code << 6).to_le_bytes())
                    .collect::<Vec<_>>();
                bytes
                    .chunks(stride)
                    .take(rows)
                    .flat_map(|row| row[..columns * expected.len()].chunks(expected.len()))
                    .filter(|sample| *sample != expected)
                    .count()
            });
            assert_eq!(
                mismatches,
                [0, 0],
                "{width}x{height}: samples the render did not write"
            );
        }
    }
}

#[test]
fn only_an_iosurface_backed_video_range_buffer_is_an_encoder_target() {
    let Some(context) = shared_context() else {
        return;
    };
    for (name, buffer, status) in [
        ("420f", pixel_buffer(64, 32, NV12_FULL, true), -2),
        ("BGRA", pixel_buffer(64, 32, BGRA, true), -2),
        (
            "xf20",
            pixel_buffer(64, 32, PIXEL_FORMAT_420_10_FULL_RANGE, true),
            -2,
        ),
        (
            "420v without an IOSurface",
            pixel_buffer(64, 32, NV12_VIDEO, false),
            -4,
        ),
    ] {
        // SAFETY: a live buffer for the call.
        let error = unsafe { context.pixel_buffer_planes(buffer.0) }.expect_err(name);
        assert_eq!(
            error,
            MetalImportError::NotRenderTarget {
                plane: 0,
                code: status
            },
            "{name}"
        );
        assert!(
            error
                .to_string()
                .contains(&format!("{} ({status})", encoder_plane_reason(status))),
            "{name}: {error}"
        );
    }
}

#[test]
fn a_failed_plane_import_releases_the_planes_it_made_and_the_next_import_works() {
    let Some(context) = shared_context() else {
        return;
    };
    inject::fail_next_import_with(1, -6683);
    let error = import(&context, pixel_buffer(64, 32, NV12_VIDEO, true)).expect_err("injected");
    assert_eq!(
        error.to_string(),
        "Metal texture import failed at texture creation (CVReturn -6683)"
    );
    assert_eq!(inject::live_textures(), 0);
    let imported = import(&context, pixel_buffer(64, 32, NV12_VIDEO, true)).expect("imports");
    assert_eq!(inject::live_textures(), 2);
    drop(imported);
    assert_eq!(inject::live_textures(), 0);
}

#[test]
fn a_pixel_buffer_names_its_iosurface() {
    let backed = pixel_buffer(64, 32, NV12_VIDEO, true);
    let plain = pixel_buffer(64, 32, NV12_VIDEO, false);
    // SAFETY: live buffers and null, which the helper accepts.
    let ids = unsafe {
        [
            pixel_buffer_surface_id(backed.0),
            pixel_buffer_surface_id(plain.0),
            pixel_buffer_surface_id(std::ptr::null_mut()),
        ]
    };
    assert!(ids[0].is_some_and(|id| id != 0), "{ids:?}");
    assert_eq!(ids[1..], [None, None]);
}

#[test]
fn helper_codes_have_words() {
    let encoder = (-6..=-1).map(encoder_plane_reason).collect::<Vec<_>>();
    assert_eq!(
        encoder,
        [
            "not an Apple-family GPU",
            "Metal returned no texture",
            "no IOSurface",
            "not two planes",
            "not video-range NV12 or P010",
            "bad argument",
        ]
    );
    let frame = (-4..=-1).map(frame_info_reason).collect::<Vec<_>>();
    assert_eq!(
        frame,
        [
            "no IOSurface",
            "not two planes",
            "pixel format is not 420v/420f/x420/xf20",
            "null argument",
        ]
    );
    assert_eq!(encoder_plane_reason(-7), "unknown refusal");
    assert_eq!(frame_info_reason(-5), "unknown refusal");
    assert_eq!(four_cc_text(NV12_VIDEO), "420v");
    assert_eq!(four_cc_text(PIXEL_FORMAT_420_10_FULL_RANGE), "xf20");
    assert_eq!(four_cc_text(32), "0x00000020");
    let helper = |step, status| MetalImportError::Helper {
        operation: "texture import",
        step,
        status,
    };
    assert_eq!(
        helper(crate::interop::ALPHA2_GPU_STEP_NO_OUTPUT, 0).to_string(),
        "Metal texture import failed at result check"
    );
    assert_eq!(
        helper(crate::interop::ALPHA2_GPU_STEP_ARGUMENTS, 0).to_string(),
        "native GPU helper arguments do not belong together"
    );
}

#[cfg(all(target_os = "macos", feature = "hwdevice"))]
#[test]
fn the_videotoolbox_adapters_take_frames_and_refuse_software_ones() {
    let Some(context) = shared_context() else {
        return;
    };
    let buffer = pixel_buffer(64, 32, NV12_VIDEO, true);
    fill(&buffer, false);
    let imported = context
        .import_surface(Arc::new(VideoToolboxFrameLease::new(frame(buffer, 64, 32))))
        .expect("a hardware frame imports");
    assert_eq!(imported.coded_size, [64, 32]);
    let error = context
        .import_surface(Arc::new(VideoToolboxFrameLease::new(frame(
            pixel_buffer(64, 32, BGRA, true),
            64,
            32,
        ))))
        .expect_err("BGRA");
    assert!(
        matches!(&error, BridgeError::UnsupportedSurface(message)
            if message.starts_with("VideoToolbox frame BGRA (64x32, 0 planes)")),
        "{error}"
    );
    let error = context
        .import_surface(Arc::new(VideoToolboxFrameLease::new(AVFrame::new())))
        .expect_err("a software frame");
    assert_ne!(error.to_string(), "");
    let frame = frame(pixel_buffer(64, 32, NV12_VIDEO, true), 64, 32);
    let planes = context.encoder_planes(&frame).expect("encoder planes");
    assert_eq!((planes.luma.width(), planes.chroma.width()), (64, 32));
    let error = context
        .encoder_planes(&AVFrame::new())
        .expect_err("a software frame");
    assert!(error.to_string().starts_with("encoder frame:"), "{error}");
}

#[cfg(all(target_os = "macos", feature = "hwdevice"))]
struct Conformance;

#[cfg(all(target_os = "macos", feature = "hwdevice"))]
impl crate::conformance::Backend for Conformance {
    type Context = SharedMetalContext;
    type Surface = VideoToolboxFrameLease;
    const BACKEND: &'static str = alpha2_ffmpeg_bridge::NativeGpuBackend::Metal.as_str();
    // `CVMetalTextureCacheCreateTextureFromImage` can return kCVReturnAllocationFailed, or
    // kCVReturnPixelBufferNotMetalCompatible, which names no fault.
    const STATUSES: &'static [(i32, Option<alpha2_ffmpeg_bridge::GpuFault>)] = &[
        (-6662, Some(alpha2_ffmpeg_bridge::GpuFault::DeviceMemory)),
        (-6683, None),
    ];

    fn context() -> Option<SharedMetalContext> {
        shared_context()
    }

    fn surface(_: &SharedMetalContext) -> Arc<VideoToolboxFrameLease> {
        let buffer = pixel_buffer(64, 32, NV12_VIDEO, true);
        fill(&buffer, false);
        Arc::new(VideoToolboxFrameLease::new(frame(buffer, 64, 32)))
    }

    fn fail_next_import(status: i32) {
        // Fail the chroma plane, so the luma texture already made must be released too.
        inject::fail_next_import_with(1, status);
    }

    fn import(
        context: &SharedMetalContext,
        surface: Arc<VideoToolboxFrameLease>,
    ) -> Result<(), crate::conformance::ImportFailure> {
        let imported = context.import_surface(surface)?;
        validated(context, || {
            sample(context, &imported.y, (64, 32));
            sample(context, &imported.uv, (32, 16));
        });
        imported.lease.submitted();
        Ok(())
    }

    fn leaked() -> u64 {
        // An import submits nothing, so only `CoreVideo` textures could leak, and the suite
        // releases them on this thread.
        inject::live_textures()
    }
}

#[cfg(all(target_os = "macos", feature = "hwdevice"))]
#[test]
fn the_metal_import_keeps_the_interop_contract() {
    crate::conformance::check::<Conformance>();
}

fn surface_id(buffer: &PixelBuffer) -> u32 {
    // SAFETY: a live buffer.
    unsafe { pixel_buffer_surface_id(buffer.0) }.expect("an IOSurface")
}

const SIZE_OF_THIS_TEST_ONLY: (usize, usize) = (3_838, 2_158);

fn living(ids: &[u32]) -> usize {
    ids.iter()
        .filter(|id| {
            // SAFETY: a lookup by number, whose +1 result is released before returning.
            unsafe {
                let surface = IOSurfaceLookup(**id);
                if surface.is_null() {
                    return false;
                }
                let size = (IOSurfaceGetWidth(surface), IOSurfaceGetHeight(surface));
                CFRelease(surface);
                size == SIZE_OF_THIS_TEST_ONLY
            }
        })
        .count()
}

fn left_after_a_while(ids: &[u32]) -> usize {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let left = living(ids);
        if left == 0 || std::time::Instant::now() >= deadline {
            return left;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn imported_surfaces_go_with_their_frames() {
    let Some(context) = shared_context() else {
        return;
    };
    let buffer = || {
        pixel_buffer(
            SIZE_OF_THIS_TEST_ONLY.0,
            SIZE_OF_THIS_TEST_ONLY.1,
            NV12_VIDEO,
            true,
        )
    };
    let held = buffer();
    let held_id = surface_id(&held);
    let held = import(&context, held).expect("imports");
    let never_imported = (0..8).map(|_| surface_id(&buffer())).collect::<Vec<_>>();
    assert_eq!(left_after_a_while(&never_imported), 0);
    let imported = (0..8)
        .map(|_| {
            let buffer = buffer();
            let id = surface_id(&buffer);
            drop(import(&context, buffer).expect("imports"));
            id
        })
        .collect::<Vec<_>>();
    context
        .gpu
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    context.flush_imports();
    assert_eq!(left_after_a_while(&imported), 0);
    assert_eq!(living(&[held_id]), 1, "a held import keeps its surface");
    drop(held);
    context.flush_imports();
    assert_eq!(left_after_a_while(&[held_id]), 0);
}
