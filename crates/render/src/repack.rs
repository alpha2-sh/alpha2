//! Decoded 4:2:0 pictures copied plane for plane into NV12 targets.
//!
//! When an output frame is exactly one decoded picture (same size and color, identity
//! presentation, nothing drawn over it), the graph's YUV-RGB-YUV round trip only adds rounding.
//! A repack copies the 8-bit codes directly instead. The host decides when an export may use
//! it; this checks only what the copy needs.

use std::sync::Arc;

use alpha2_media::{Rect, YuvFormat};
use alpha2_shaders::YUV_REPACK_WGSL;

use crate::graph_submit::{FrameSubmitTimings, begin_source_work, stage_source_submissions};
use crate::pipeline::CachedYuvRepackPipeline;
use crate::prepared_frame::FramePack;
use crate::yuv::{
    ExternalTextureLease, GpuVideoPlanes, PendingSourceWork, SourceWork, YuvFrame, upload_plane,
    validate_plane,
};
use crate::{Nv12PlaneTargets, RenderError, RenderSize, Renderer, UploadTexture};

/// The decoded picture a repack reads.
#[derive(Debug)]
#[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
pub enum RepackSource<'a> {
    /// Planes in CPU memory, uploaded by the repack.
    Cpu(YuvFrame<'a>),
    /// Planes already on the device, with the lease keeping them alive until submission completes.
    Gpu {
        /// The decoded planes.
        planes: GpuVideoPlanes<'a>,
        /// Native ownership and synchronization.
        lease: Arc<dyn ExternalTextureLease>,
    },
}

impl RepackSource<'_> {
    const fn format(&self) -> YuvFormat {
        match self {
            Self::Cpu(frame) => frame.format,
            Self::Gpu { planes, .. } => planes.format,
        }
    }

    const fn size(&self) -> RenderSize {
        match self {
            Self::Cpu(frame) => frame.size,
            Self::Gpu { planes, .. } => planes.size,
        }
    }
}

const REPACK_SAMPLE_COST: crate::effect_cost::EffectCost =
    crate::effect_cost::EffectCost::fixed(1, 0);

impl Renderer {
    /// Copies the `visible` part of a decoded 8-bit 4:2:0 picture into same-size NV12 targets,
    /// sample for sample, in one submission. Counted as a repack in diagnostics.
    ///
    /// # Errors
    /// [`RenderError::InvalidImageData`] for a picture that is not 8-bit 4:2:0, malformed CPU
    /// planes, or a visible rect outside the picture or not on a chroma sample;
    /// [`RenderError::InvalidPlaneTarget`] for mismatched targets;
    /// [`RenderError::ExternalTextureSync`] when a lease cannot stage its synchronization.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn repack_nv12_timed(
        &self,
        source: RepackSource<'_>,
        visible: Rect,
        targets: Nv12PlaneTargets<'_>,
        timings: &mut FrameSubmitTimings,
    ) -> Result<(), RenderError> {
        let started = web_time::Instant::now();
        let format = source.format();
        if format != YuvFormat::I420 && format != YuvFormat::NV12 {
            return Err(RenderError::InvalidImageData);
        }
        let coded = source.size();
        self.validate_size(coded)?;
        let output = RenderSize::new(visible.width, visible.height)?;
        let inside = visible
            .x
            .checked_add(visible.width)
            .is_some_and(|right| right <= coded.width)
            && visible
                .y
                .checked_add(visible.height)
                .is_some_and(|bottom| bottom <= coded.height);
        if !inside
            || !visible.x.is_multiple_of(2)
            || !visible.y.is_multiple_of(2)
            || !output.width.is_multiple_of(2)
            || !output.height.is_multiple_of(2)
        {
            return Err(RenderError::InvalidImageData);
        }
        targets.check(output)?;
        if targets.pack() != FramePack::Nv12 {
            return Err(RenderError::InvalidPlaneTarget);
        }
        self.check_submitted_work()?;
        let passes = self.repack_passes(source, visible, targets)?;
        self.submit_repack(&passes, started, timings)
    }

    /// Luma and chroma passes of one repack. The lease and uploads ride with the first; both share
    /// one submission, which they must outlive.
    fn repack_passes(
        &self,
        source: RepackSource<'_>,
        visible: Rect,
        targets: Nv12PlaneTargets<'_>,
    ) -> Result<[PendingSourceWork; 2], RenderError> {
        let format = source.format();
        let (uploads, planes, lease) = match source {
            RepackSource::Cpu(frame) => {
                let uploads = self.upload_repack_planes(&frame)?;
                let views = uploads
                    .iter()
                    .map(|upload| upload.view().clone())
                    .collect::<Vec<_>>();
                (uploads, views, None)
            }
            RepackSource::Gpu { planes, lease } => (
                Vec::new(),
                [Some(planes.y), Some(planes.chroma), planes.v]
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect(),
                Some(lease),
            ),
        };
        if format.interleaved_chroma != (planes.len() == 2) {
            return Err(RenderError::InvalidImageData);
        }
        let cached = self.yuv_repack_pipeline()?;
        let origin = [visible.x, visible.y, visible.x / 2, visible.y / 2]
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect::<Vec<_>>();
        let pass = |label: &'static str,
                    pipeline: &wgpu::RenderPipeline,
                    target: &wgpu::TextureView,
                    uploads: Vec<UploadTexture>,
                    external_leases: Vec<Arc<dyn ExternalTextureLease>>| {
            PendingSourceWork::new(SourceWork {
                label,
                conversion: false,
                pipeline: pipeline.clone(),
                layout: cached.bind_group_layout.clone(),
                textures: [
                    (0, planes[0].clone()),
                    (1, planes[1].clone()),
                    (2, planes.get(2).unwrap_or(&planes[1]).clone()),
                ]
                .into_iter()
                .collect(),
                uniform_binding: 3,
                uniform: origin.clone(),
                sampler: None,
                output_view: target.clone(),
                output_size: RenderSize {
                    width: target.texture().width(),
                    height: target.texture().height(),
                },
                work: crate::FrameCost::of(
                    REPACK_SAMPLE_COST,
                    u64::from(target.texture().width()) * u64::from(target.texture().height()),
                ),
                uploads,
                external_leases,
            })
        };
        Ok([
            pass(
                "alpha2 YUV repack luma pass",
                &cached.luma,
                targets.luma,
                uploads,
                lease.into_iter().collect(),
            ),
            pass(
                "alpha2 YUV repack chroma pass",
                if format.interleaved_chroma {
                    &cached.interleaved_chroma
                } else {
                    &cached.planar_chroma
                },
                targets.chroma,
                Vec::new(),
                Vec::new(),
            ),
        ])
    }

    /// Encodes and submits a repack, staging its lease's synchronization on that submission.
    fn submit_repack(
        &self,
        passes: &[PendingSourceWork; 2],
        started: web_time::Instant,
        timings: &mut FrameSubmitTimings,
    ) -> Result<(), RenderError> {
        let frame = self.frame_lock.hold();
        let mut command_encoder = self.command_encoder("alpha2 YUV repack encoder");
        let work = begin_source_work(&frame, &[&passes[0], &passes[1]]);
        let mut uniforms = self.uniform_buffers.acquire(
            self.gpu.device(),
            crate::prepared_frame::source_uniform_capacity(&work, self.uniform_alignment()),
        );
        for ticket in &work {
            ticket.encode(self, &mut command_encoder, &mut uniforms)?;
        }
        // A repack reads nothing back, so its canary goes in a buffer of its own.
        let (canary_buffer, canary) = self.canaries.encode_own(&self.gpu, &mut command_encoder)?;
        uniforms.flush(self.gpu.queue());
        let command_buffer = command_encoder.finish();
        let command_encode = started.elapsed();
        let staged = web_time::Instant::now();
        let held = stage_source_submissions(&work)?;
        let source_acquire = staged.elapsed();
        let submitted = self.submit_measured([command_buffer.holding(held)], true)?;
        uniforms.recycle();
        self.submission_canaries
            .track(&self.gpu, canary_buffer, canary);
        let completing = web_time::Instant::now();
        // Both passes share one submission, counted once.
        for (index, ticket) in work.into_iter().enumerate() {
            ticket.complete(self, index == 0);
        }
        crate::diagnostics::record_yuv_repack(&self.diagnostics);
        *timings = FrameSubmitTimings {
            graph_build: timings.graph_build,
            command_encode,
            source_acquire,
            queue_lock_wait: submitted.timings.queue_lock_wait,
            queue_submit: submitted.timings.queue_submit,
            lease_retire: submitted.lease_retire,
            complete: completing.elapsed(),
        };
        Ok(())
    }

    /// Uploads CPU planes at their own formats: `R8` luma, and `RG8` or two `R8` chroma planes.
    fn upload_repack_planes(
        &self,
        frame: &YuvFrame<'_>,
    ) -> Result<Vec<UploadTexture>, RenderError> {
        let format = frame.format;
        let (chroma_width, chroma_height) = format.chroma_size(frame.size.width, frame.size.height);
        let pairs = if format.interleaved_chroma { 2 } else { 1 };
        let specs = [
            (
                "alpha2 repack Y plane",
                frame.size.width,
                frame.size.height,
                1_u32,
            ),
            ("alpha2 repack U plane", chroma_width, chroma_height, pairs),
            ("alpha2 repack V plane", chroma_width, chroma_height, 1),
        ];
        frame
            .planes
            .iter()
            .zip(specs)
            .take(format.color_plane_count())
            .map(|(plane, (label, width, height, samples))| {
                validate_plane(plane.bytes, plane.stride, width * samples, height)?;
                upload_plane(
                    self,
                    label,
                    *plane,
                    (width, height),
                    if samples == 2 {
                        wgpu::TextureFormat::Rg8Unorm
                    } else {
                        wgpu::TextureFormat::R8Unorm
                    },
                )
            })
            .collect()
    }

    fn yuv_repack_pipeline(&self) -> Result<&CachedYuvRepackPipeline, RenderError> {
        self.pipelines
            .yuv_repack
            .get_or_create("the YUV repack", || {
                crate::gpu_errors::create_checked(self.gpu.device(), || {
                    let texture = |binding| wgpu::BindGroupLayoutEntry {
                        binding,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    };
                    let bind_group_layout = self.gpu.device().create_bind_group_layout(
                        &wgpu::BindGroupLayoutDescriptor {
                            label: Some("alpha2 YUV repack layout"),
                            entries: &[
                                texture(0),
                                texture(1),
                                texture(2),
                                wgpu::BindGroupLayoutEntry {
                                    binding: 3,
                                    visibility: wgpu::ShaderStages::FRAGMENT,
                                    ty: wgpu::BindingType::Buffer {
                                        ty: wgpu::BufferBindingType::Uniform,
                                        has_dynamic_offset: true,
                                        min_binding_size: None,
                                    },
                                    count: None,
                                },
                            ],
                        },
                    );
                    let shader =
                        self.gpu
                            .device()
                            .create_shader_module(wgpu::ShaderModuleDescriptor {
                                label: Some("alpha2 YUV repack shader"),
                                source: wgpu::ShaderSource::Wgsl(YUV_REPACK_WGSL.into()),
                            });
                    let layout =
                        self.gpu
                            .device()
                            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                                label: Some("alpha2 YUV repack pipeline layout"),
                                bind_group_layouts: &[Some(&bind_group_layout)],
                                immediate_size: 0,
                            });
                    let pipeline = |label, entry_point, format: wgpu::TextureFormat| {
                        self.gpu
                            .device()
                            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                                label: Some(label),
                                layout: Some(&layout),
                                vertex: wgpu::VertexState {
                                    module: &shader,
                                    entry_point: Some("vs"),
                                    buffers: &[],
                                    compilation_options: wgpu::PipelineCompilationOptions::default(
                                    ),
                                },
                                fragment: Some(wgpu::FragmentState {
                                    module: &shader,
                                    entry_point: Some(entry_point),
                                    targets: &[Some(format.into())],
                                    compilation_options: wgpu::PipelineCompilationOptions::default(
                                    ),
                                }),
                                primitive: wgpu::PrimitiveState::default(),
                                depth_stencil: None,
                                multisample: wgpu::MultisampleState::default(),
                                multiview_mask: None,
                                cache: None,
                            })
                    };
                    CachedYuvRepackPipeline {
                        luma: pipeline(
                            "alpha2 YUV repack luma pipeline",
                            "luma_fs",
                            wgpu::TextureFormat::R8Unorm,
                        ),
                        interleaved_chroma: pipeline(
                            "alpha2 YUV repack interleaved chroma pipeline",
                            "interleaved_chroma_fs",
                            wgpu::TextureFormat::Rg8Unorm,
                        ),
                        planar_chroma: pipeline(
                            "alpha2 YUV repack planar chroma pipeline",
                            "planar_chroma_fs",
                            wgpu::TextureFormat::Rg8Unorm,
                        ),
                        bind_group_layout,
                    }
                })
            })
    }
}
