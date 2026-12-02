use crate::bind_group::OffsetBindGroup;
use crate::composite::{
    COMPOSITE_SAMPLE_COST, PassTarget, PixelRect, UNIFORM_BINDING, clear_target, encode_batch,
    is_degenerate, is_invisible, layer_bounds, layer_samples, stored_format_pipeline,
    texture_entry, validate_visual,
};
use crate::effect_cost::EffectCost;
use crate::pipeline::CachedPipeline;
use crate::uniform::{UniformArenaLease, float_uniform_bytes};
use crate::{LayerTransform, RenderError, RenderSize, Renderer};
use alpha2_shaders::COMPOSITE_SUM_WGSL;

/// Most placements of one [`crate::RenderGraph::add_sum`] node.
pub const MAX_SUM_PLACEMENTS: usize = 64;

const CONTROL_FLOATS: usize = 12;
const PLACEMENT_FLOATS: usize = 16;
pub(crate) const SUM_UNIFORM_FLOATS: usize = CONTROL_FLOATS + PLACEMENT_FLOATS * MAX_SUM_PLACEMENTS;

const SUM_ENCODE_COST: EffectCost = EffectCost::fixed(0, 3);
const SUM_DECODE_COST: EffectCost = EffectCost::fixed(0, 3);

const SOURCE_BINDING: u32 = 0;

pub(crate) struct PreparedSum {
    pub(crate) drawn: Vec<(usize, PixelRect)>,
    pub(crate) region: PixelRect,
    pub(crate) work: crate::FrameCost,
    pub(crate) pass: alpha2_gpu::PassKey,
}

pub(crate) fn sum_bounds(placements: &[LayerTransform], size: RenderSize) -> Option<PixelRect> {
    placements
        .iter()
        .filter(|placement| !is_degenerate(**placement) && !is_invisible(**placement))
        .filter_map(|placement| layer_bounds(*placement, size))
        .reduce(PixelRect::union)
}

#[expect(
    clippy::float_cmp,
    reason = "only the exact identity maps every source pixel onto its own target pixel"
)]
pub(crate) fn is_identity_placement(visual: LayerTransform) -> bool {
    visual.position == [0.5, 0.5]
        && visual.anchor == [0.5, 0.5]
        && visual.scale == [1.0, 1.0]
        && visual.rotation_degrees == 0.0
}

impl Renderer {
    pub(crate) fn prepare_sum(
        &self,
        placements: &[LayerTransform],
        texture: RenderSize,
        size: RenderSize,
    ) -> PreparedSum {
        let drawn = self
            .drawn_layers(placements.iter().copied(), size)
            .into_iter()
            .map(|(index, bounds, _)| (index, bounds))
            .collect::<Vec<_>>();
        let region = drawn
            .iter()
            .map(|(_, bounds)| *bounds)
            .reduce(PixelRect::union)
            .unwrap_or(PixelRect::EMPTY);
        let max_filter_samples = self.quality_controls().max_filter_samples;
        let mut work = crate::FrameCost::of(SUM_ENCODE_COST, region.area());
        for (index, bounds) in &drawn {
            let samples = layer_samples(placements[*index], texture, size, max_filter_samples);
            work.add_cost(crate::FrameCost::of(
                COMPOSITE_SAMPLE_COST.times(samples).plus(SUM_DECODE_COST),
                bounds.area(),
            ));
        }
        PreparedSum {
            drawn,
            region,
            work,
            pass: crate::submission_pilot::PassKind::Composite.key(size.pixels()),
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one pass's encoder, inputs, plan and target"
    )]
    pub(crate) fn encode_sum_pass(
        &self,
        encoder: &mut crate::renderer::RenderEncoder,
        size: RenderSize,
        source: &wgpu::TextureView,
        placements: &[LayerTransform],
        prepared: &PreparedSum,
        blend_space: crate::BlendSpace,
        output: &wgpu::TextureView,
        uniforms: &mut UniformArenaLease,
    ) -> Result<u64, RenderError> {
        for placement in placements {
            validate_visual(*placement)?;
        }
        if prepared.drawn.is_empty() {
            clear_target(encoder, output, [0.0; 4]);
            return Ok(1);
        }
        let cached = self.sum_pipeline()?;
        let bind_group = self.sum_bind_group(
            cached,
            source,
            placements,
            prepared,
            (blend_space, size),
            uniforms,
        )?;
        let region = prepared.region;
        let placement = encoder.place_pass(prepared.work, region, true, Some(prepared.pass), None);
        encoder.encode_pieces(placement, region, |encoder, piece| {
            encode_batch(
                encoder,
                &cached.pipeline,
                (&bind_group, &self.linear_sampler),
                output,
                PassTarget {
                    load: if piece.first {
                        wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                    } else {
                        wgpu::LoadOp::Load
                    },
                    scissor: piece.scissor.or(Some(region)),
                },
            );
        });
        Ok(1)
    }

    fn sum_bind_group(
        &self,
        cached: &CachedPipeline,
        source: &wgpu::TextureView,
        placements: &[LayerTransform],
        prepared: &PreparedSum,
        (blend_space, size): (crate::BlendSpace, RenderSize),
        uniforms: &mut UniformArenaLease,
    ) -> Result<OffsetBindGroup<1>, RenderError> {
        debug_assert!(prepared.drawn.len() <= MAX_SUM_PLACEMENTS);
        let mut values = [0.0_f32; SUM_UNIFORM_FLOATS];
        #[expect(
            clippy::cast_precision_loss,
            reason = "counts and pixel sizes far below 2^24"
        )]
        let controls = [
            blend_space.shader_value(),
            self.quality_controls().max_filter_samples as f32,
            prepared.drawn.len() as f32,
            0.0,
            size.width as f32,
            size.height as f32,
        ];
        values[..controls.len()].copy_from_slice(&controls);
        for ((index, bounds), slot) in prepared.drawn.iter().zip(
            values[CONTROL_FLOATS..]
                .as_chunks_mut::<PLACEMENT_FLOATS>()
                .0,
        ) {
            let visual = placements[*index];
            #[expect(
                clippy::cast_precision_loss,
                reason = "pixel coordinates far below 2^24"
            )]
            slot.copy_from_slice(&[
                visual.position[0],
                visual.position[1],
                visual.anchor[0],
                visual.anchor[1],
                visual.scale[0],
                visual.scale[1],
                visual.rotation_degrees.to_radians(),
                visual.opacity,
                0.0,
                0.0,
                0.0,
                0.0,
                bounds.x as f32,
                bounds.y as f32,
                (bounds.x + bounds.width) as f32,
                (bounds.y + bounds.height) as f32,
            ]);
        }
        let uniform = uniforms.write(bytemuck::cast_slice(&values))?;
        Ok(OffsetBindGroup {
            group: self.bind_group(&wgpu::BindGroupDescriptor {
                label: Some("alpha2 sum bind group"),
                layout: &cached.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: SOURCE_BINDING,
                        resource: wgpu::BindingResource::TextureView(source),
                    },
                    wgpu::BindGroupEntry {
                        binding: UNIFORM_BINDING,
                        resource: uniforms.dynamic_binding(uniform.size()),
                    },
                ],
            }),
            offsets: [uniform.dynamic_offset()],
        })
    }

    pub(crate) fn sum_pipeline(&self) -> Result<&CachedPipeline, RenderError> {
        const LABEL: &str = "alpha2 sum pipeline";
        if let Some(cached) = self.pipelines.sum.get() {
            return Ok(cached);
        }
        let device = self.gpu.device();
        let created = crate::diagnostics::timed_pipeline_creation(
            &self.diagnostics,
            || LABEL.to_owned(),
            || {
                crate::gpu_errors::create_checked(device, || {
                    let bind_group_layout =
                        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                            label: Some("alpha2 sum bind group layout"),
                            entries: &[
                                texture_entry(SOURCE_BINDING, true),
                                wgpu::BindGroupLayoutEntry {
                                    binding: UNIFORM_BINDING,
                                    visibility: wgpu::ShaderStages::FRAGMENT,
                                    ty: wgpu::BindingType::Buffer {
                                        ty: wgpu::BufferBindingType::Uniform,
                                        has_dynamic_offset: true,
                                        min_binding_size: std::num::NonZeroU64::new(
                                            float_uniform_bytes(SUM_UNIFORM_FLOATS),
                                        ),
                                    },
                                    count: None,
                                },
                            ],
                        });
                    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("alpha2 sum shader"),
                        source: wgpu::ShaderSource::Wgsl(COMPOSITE_SUM_WGSL.into()),
                    });
                    let pipeline = stored_format_pipeline(
                        device,
                        [&bind_group_layout, &self.linear_sampler.layout],
                        &shader,
                        self.intermediate_format(),
                        "fs_sum",
                        LABEL,
                    );
                    CachedPipeline {
                        bind_group_layout,
                        pipeline,
                    }
                })
            },
        )
        .map_err(|kind| RenderError::Gpu { kind })?;
        Ok(self.pipelines.sum.get_or_init(|| created))
    }
}
