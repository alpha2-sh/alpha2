use crate::bind_group::OffsetBindGroup;
use crate::effect_cost::EffectCost;
use crate::{
    BlendMode, Color, GraphError, GraphLayer, RenderError, RenderGraph, RenderSize,
    RenderedTexture, Renderer, SourceView,
    pipeline::CachedCompositePipeline,
    uniform::{BATCH_UNIFORM_FLOATS, UniformArenaLease, float_uniform_bytes},
};
use alpha2_shaders::COMPOSITE_WGSL;

/// Most layers per composite pass (`BATCH_LAYERS` in composite.wesl). With the backdrop this
/// stays within the 16 sampled textures per stage of a WebGL2-class device.
pub(crate) const COMPOSITE_BATCH_LAYERS: usize = 8;

/// Placement and opacity of one composited layer.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct LayerTransform {
    /// Normalized output translation, as `[x, y]`.
    pub position: [f32; 2],
    /// Normalized source anchor, as `[x, y]`.
    pub anchor: [f32; 2],
    /// Per-axis scale, as `[x, y]`.
    pub scale: [f32; 2],
    /// Clockwise rotation in degrees.
    pub rotation_degrees: f32,
    /// Opacity from zero to one.
    pub opacity: f32,
}

impl LayerTransform {
    /// Where the layer's corners land on a target `width` by `height` pixels: top left, top
    /// right, bottom left, bottom right of the source, each as `[x, y]`.
    #[must_use]
    pub fn corners(self, width: f64, height: f64) -> [[f64; 2]; 4] {
        let (turn_sin, turn_cos) = libm::sincos(f64::from(self.rotation_degrees).to_radians());
        let corner = |u: f64, v: f64| {
            let x = (u - f64::from(self.anchor[0])) * f64::from(self.scale[0]) * width;
            let y = (v - f64::from(self.anchor[1])) * f64::from(self.scale[1]) * height;
            [
                f64::from(self.position[0]) * width + turn_cos * x - turn_sin * y,
                f64::from(self.position[1]) * height + turn_sin * x + turn_cos * y,
            ]
        };
        [
            corner(0.0, 0.0),
            corner(1.0, 0.0),
            corner(0.0, 1.0),
            corner(1.0, 1.0),
        ]
    }
}

/// One decoded, premultiplied sRGB layer and its presentation controls.
#[derive(Copy, Clone, Debug)]
#[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
pub struct CompositeLayer<'a> {
    /// Source texture sampled by this layer.
    pub texture: &'a wgpu::TextureView,
    /// Layer transform and opacity.
    pub visual: LayerTransform,
    /// Artistic blend operation evaluated before source-over coverage.
    pub blend_mode: BlendMode,
}

#[derive(Clone, Copy)]
pub(crate) struct CompositeTarget<'a> {
    /// Composited over by the first layer; transparent when `None`.
    pub(crate) background: Option<Color>,
    pub(crate) blend_space: crate::BlendSpace,
    pub(crate) output: &'a wgpu::Texture,
    pub(crate) output_view: &'a wgpu::TextureView,
}

impl Renderer {
    /// Composites layers in slice order onto a transparent RGBA target.
    ///
    /// Inputs and output are premultiplied sRGB; blending uses the renderer's
    /// [`crate::BlendSpace`].
    ///
    /// # Errors
    /// Returns [`RenderError::InvalidVisual`] for non-finite or out-of-range layer values. A
    /// zero-scale layer is valid and draws nothing.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn render_layers(
        &self,
        size: RenderSize,
        layers: &[CompositeLayer<'_>],
    ) -> Result<RenderedTexture, RenderError> {
        let mut graph = RenderGraph::new(size);
        let mut graph_layers = Vec::with_capacity(layers.len());
        for layer in layers {
            graph_layers.push(GraphLayer {
                source: graph.add_source(SourceView::from_wgpu(layer.texture)),
                visual: layer.visual,
                blend_mode: layer.blend_mode,
            });
        }
        let output = graph
            .add_composite(graph_layers)
            .map_err(GraphError::into_render_error)?;
        graph
            .set_output(output)
            .map_err(GraphError::into_render_error)?;
        self.execute_graph(&graph)
            .map_err(GraphError::into_render_error)
    }

    /// Composites `layers` over `background` into `output`, returning the passes encoded.
    ///
    /// Layers that miss the target or have zero opacity are skipped. Small layers batch up to
    /// [`Self::composite_batch_layers`] per pass and always draw with the loop pipeline, so a lone
    /// small layer and a batch run identical code. Large layers get their own one-layer pass.
    /// The first pass clears to the background; a later batch covering half the target or more
    /// ping-pongs full-frame between two textures, while a smaller one draws in place, scissored,
    /// over a copy of its region.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn encode_layers_pass(
        &self,
        encoder: &mut crate::renderer::RenderEncoder,
        size: RenderSize,
        layers: &[CompositeLayer<'_>],
        prepared: &crate::prepared_frame::PreparedComposite,
        target: CompositeTarget<'_>,
        uniforms: &mut UniformArenaLease,
    ) -> Result<u64, RenderError> {
        let CompositeTarget {
            background,
            blend_space,
            output,
            output_view,
        } = target;
        for layer in layers {
            validate_visual(layer.visual)?;
        }
        let format = self.intermediate_format();
        let drawn = prepared
            .drawn
            .iter()
            .map(|(index, bounds, tier)| (&layers[*index], *bounds, *tier))
            .collect::<Vec<_>>();
        let background = stored_background(background, format);
        if drawn.is_empty() {
            // What a first layer writes where it does not reach, so an empty canvas matches.
            clear_target(encoder, output_view, background);
            return Ok(1);
        }

        let cached = self.composite_pipeline()?;
        let preparation = BatchPreparationContext {
            renderer: self,
            layout: &cached.bind_group_layout,
            no_backdrop: &self.empty_input,
            blend_space,
            max_filter_samples: self.quality_controls().max_filter_samples,
            output_size: size,
            background,
        };
        let batches = prepared
            .batches
            .iter()
            .map(|batch| (&drawn[batch.layers.clone()], batch))
            .collect::<Vec<_>>();
        let bounded = |bounds: &PixelRect| under_half(*bounds, size);
        let ((first, first_batch), rest) = batches.split_first().expect("a layer is drawn");
        let first_program = self.batch_program(first);
        let first = prepare_batch(&preparation, None, first, uniforms)?;
        // The clear writes the stored background, so a small first batch can draw only inside its
        // bounds.
        let first_pass = PassTarget {
            load: wgpu::LoadOp::Clear(stored_color(background)),
            scissor: bounded(&first_batch.bounds).then_some(first_batch.bounds),
        };
        if rest.is_empty() {
            self.draw_batch(
                encoder,
                cached,
                first_program,
                &first,
                (first_batch, prepared.pass),
                (output_view, first_pass),
                None,
            )?;
            return Ok(1);
        }

        let scratch = self.textures.acquire(
            self.gpu.device(),
            size,
            format,
            "alpha2 layer composition scratch",
        );
        let textures = [output, scratch.texture()];
        let views = [output_view, scratch.view()];
        // Each full-frame batch flips the target; start so the last one lands in `output`.
        let mut current = rest
            .iter()
            .filter(|(_, batch)| !bounded(&batch.bounds))
            .count()
            % 2;
        self.draw_batch(
            encoder,
            cached,
            first_program,
            &first,
            (first_batch, prepared.pass),
            (views[current], first_pass),
            None,
        )?;
        for (layers, batch) in rest {
            let other = 1 - current;
            let program = self.batch_program(layers);
            if bounded(&batch.bounds) {
                let prepared_batch =
                    prepare_batch(&preparation, Some(views[other]), layers, uniforms)?;
                // A pass cannot read the texture it writes, so copy the backdrop region aside
                // first.
                self.draw_batch(
                    encoder,
                    cached,
                    program,
                    &prepared_batch,
                    (batch, prepared.pass),
                    (
                        views[current],
                        PassTarget {
                            load: wgpu::LoadOp::Load,
                            scissor: Some(batch.bounds),
                        },
                    ),
                    Some((textures[current], textures[other])),
                )?;
            } else {
                let prepared_batch =
                    prepare_batch(&preparation, Some(views[current]), layers, uniforms)?;
                self.draw_batch(
                    encoder,
                    cached,
                    program,
                    &prepared_batch,
                    (batch, prepared.pass),
                    (views[other], PassTarget::WHOLE),
                    None,
                )?;
                current = other;
            }
        }
        debug_assert_eq!(current, 0);
        Ok(u64::try_from(batches.len()).unwrap_or(u64::MAX))
    }

    /// The program a batch draws with; a multi-layer batch always uses the loop.
    fn batch_program(
        &self,
        batch: &[(&CompositeLayer<'_>, PixelRect, LayerTier)],
    ) -> (CompositeProgram, LayerTier, usize) {
        let tier = batch[0].2;
        debug_assert!(batch.iter().all(|(_, _, other)| *other == tier));
        let program = self.composite_program(tier);
        debug_assert!(batch.len() == 1 || program == CompositeProgram::Loop);
        (program, tier, batch.len())
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_batch(
        &self,
        encoder: &mut crate::renderer::RenderEncoder,
        cached: &CachedCompositePipeline,
        (program, tier, layers): (CompositeProgram, LayerTier, usize),
        bind_group: &OffsetBindGroup<1>,
        (batch, key): (&crate::prepared_frame::PreparedBatch, alpha2_gpu::PassKey),
        (target, pass): (&wgpu::TextureView, PassTarget),
        backdrop: Option<(&wgpu::Texture, &wgpu::Texture)>,
    ) -> Result<(), RenderError> {
        let pipeline = self.composite_program_pipeline(cached, program)?;
        #[cfg(not(test))]
        let _ = (tier, layers);
        let placement = encoder.place_pass(batch.work, batch.region, true, Some(key), None);
        if let Some((from, to)) = backdrop {
            copy_region(encoder, from, to, batch.bounds);
        }
        encoder.encode_pieces(placement, batch.region, |encoder, piece| {
            #[cfg(test)]
            {
                let mut log = self
                    .composite_pipelines
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                log.passes += 1;
                log.drawn
                    .insert((program, pipeline.clone(), tier, layers > 1));
            }
            let piece = PassTarget {
                load: if piece.first {
                    pass.load
                } else {
                    wgpu::LoadOp::Load
                },
                scissor: piece.scissor.or(pass.scissor),
            };
            encode_batch(
                encoder,
                pipeline,
                (bind_group, &self.linear_sampler),
                target,
                piece,
            );
        });
        Ok(())
    }

    /// Whether small layers are batched and drawn with the loop pipeline: on a GPU, and in tests
    /// that set `composite_batch_limit`.
    pub(crate) fn batches_small_layers(&self) -> bool {
        #[cfg(test)]
        {
            if self
                .composite_batch_limit
                .load(std::sync::atomic::Ordering::Relaxed)
                > 0
            {
                return true;
            }
        }
        !self.gpu.capabilities().software_rasterizer
    }

    /// The program for a layer of `tier`: the loop for small layers when batching, otherwise the
    /// one-layer program.
    ///
    /// Small layers always use the loop, alone or batched, because Metal, D3D12 and GL compilers
    /// contract two separate programs differently and the stored bytes differ in the last bit.
    /// Software rasterizers execute every branch, so they never batch.
    pub(crate) fn composite_program(&self, tier: LayerTier) -> CompositeProgram {
        if tier == LayerTier::Small && self.batches_small_layers() {
            CompositeProgram::Loop
        } else {
            CompositeProgram::OneLayer
        }
    }

    /// Most layers per composite pass: [`COMPOSITE_BATCH_LAYERS`] on a GPU, one on a software
    /// rasterizer, or `composite_batch_limit` in tests.
    ///
    /// A GPU runs a layer's step only on quads overlapping it, so batching saves passes, barriers
    /// and backdrop copies. A software rasterizer pays for the whole batch area per layer.
    pub(crate) fn composite_batch_layers(&self) -> usize {
        #[cfg(test)]
        {
            let limit = self
                .composite_batch_limit
                .load(std::sync::atomic::Ordering::Relaxed);
            if limit > 0 {
                return limit.min(COMPOSITE_BATCH_LAYERS);
            }
        }
        if self.batches_small_layers() {
            COMPOSITE_BATCH_LAYERS
        } else {
            1
        }
    }

    /// Shader and layout shared by both composite pipelines, created on first use.
    pub(crate) fn composite_pipeline(&self) -> Result<&CachedCompositePipeline, RenderError> {
        let device = self.gpu.device();
        self.pipelines
            .composite
            .get_or_create("the layer composite", || {
                crate::gpu_errors::create_checked(device, || {
                    let bind_group_layout = batch_layout(device);
                    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("alpha2 layer composite shader"),
                        source: wgpu::ShaderSource::Wgsl(COMPOSITE_WGSL.into()),
                    });
                    CachedCompositePipeline {
                        bind_group_layout,
                        shader,
                        programs: Default::default(),
                    }
                })
            })
    }

    pub(crate) fn composite_program_pipeline<'a>(
        &self,
        cached: &'a CachedCompositePipeline,
        program: CompositeProgram,
    ) -> Result<&'a wgpu::RenderPipeline, RenderError> {
        let (slot, entry, label) = match program {
            CompositeProgram::Loop => (0, "fs", "alpha2 small layer composite pipeline"),
            CompositeProgram::OneLayer => (1, "fs_layer", "alpha2 large layer composite pipeline"),
        };
        cached.programs[slot].get_or_create("the layer composite", || {
            #[cfg(test)]
            let entry = if self
                .fail_next_pipeline
                .swap(false, std::sync::atomic::Ordering::Relaxed)
            {
                "an_entry_point_the_shader_lacks"
            } else {
                entry
            };
            let created = crate::diagnostics::timed_pipeline_creation(
                &self.diagnostics,
                || label.to_owned(),
                || {
                    crate::gpu_errors::create_checked(self.gpu.device(), || {
                        stored_format_pipeline(
                            self.gpu.device(),
                            [&cached.bind_group_layout, &self.linear_sampler.layout],
                            &cached.shader,
                            self.intermediate_format(),
                            entry,
                            label,
                        )
                    })
                },
            )?;
            #[cfg(test)]
            {
                self.composite_pipelines
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .created
                    .push(program);
            }
            Ok(created)
        })
    }

    /// Drawn layers by index with their reachable target pixels and tier; skips layers that miss
    /// or have zero opacity.
    pub(crate) fn drawn_layers(
        &self,
        visuals: impl Iterator<Item = LayerTransform>,
        size: RenderSize,
    ) -> Vec<(usize, PixelRect, LayerTier)> {
        self.drawn_content_layers(visuals.map(|visual| (visual, None)), size)
    }

    #[cfg_attr(not(test), allow(clippy::unused_self))]
    pub(crate) fn drawn_content_layers(
        &self,
        layers: impl Iterator<Item = (LayerTransform, Option<PixelRect>)>,
        size: RenderSize,
    ) -> Vec<(usize, PixelRect, LayerTier)> {
        #[cfg(test)]
        let full_frame = self
            .full_frame_layers
            .load(std::sync::atomic::Ordering::Relaxed);
        #[cfg(not(test))]
        let full_frame = false;
        layers
            .enumerate()
            .filter_map(|(index, (visual, content))| {
                if is_degenerate(visual) || is_invisible(visual) {
                    return None;
                }
                let bounds = layer_bounds(visual, size).and_then(|bounds| match content {
                    None => Some(bounds),
                    Some(content) => {
                        Some(bounds.intersection(content)).filter(|shared| shared.area() > 0)
                    }
                });
                // Drawn full-frame in tests, a layer keeps its bounded tier so the pipeline
                // matches.
                let tier = LayerTier::of(bounds.unwrap_or(PixelRect::EMPTY), size);
                if full_frame {
                    Some((index, PixelRect::whole(size), tier))
                } else {
                    bounds.map(|bounds| (index, bounds, tier))
                }
            })
            .collect()
    }

    pub(crate) fn warm_composite(&self, layers: usize) -> Result<(), RenderError> {
        if layers == 0 {
            return Ok(());
        }
        let cached = self.composite_pipeline()?;
        self.composite_program_pipeline(cached, CompositeProgram::OneLayer)?;
        if self.batches_small_layers() {
            self.composite_program_pipeline(cached, CompositeProgram::Loop)?;
        }
        Ok(())
    }
}

/// A drawn layer's size class. It alone decides both batching ([`composite_batches`]) and the
/// program ([`Renderer::composite_program`]), so the two cannot disagree.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) enum LayerTier {
    /// Bounds under half the target: may share a pass.
    Small,
    /// Bounds of half the target or more: always a pass of its own.
    Large,
}

impl LayerTier {
    pub(crate) fn of(bounds: PixelRect, size: RenderSize) -> Self {
        if under_half(bounds, size) {
            Self::Small
        } else {
            Self::Large
        }
    }
}

fn under_half(bounds: PixelRect, size: RenderSize) -> bool {
    bounds.area() * 2 < PixelRect::whole(size).area()
}

/// Entry points of composite.wesl sharing `composite_layer`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) enum CompositeProgram {
    /// `fs`: the pass's layers in a loop, count in a uniform.
    Loop,
    /// `fs_layer`: one layer, no loop.
    OneLayer,
}

/// Test-only record of composite pipelines created and drawn with.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct CompositePipelineLog {
    pub(crate) created: Vec<CompositeProgram>,
    pub(crate) passes: usize,
    /// Distinct (program, pipeline, tier, multi-layer) combinations drawn.
    pub(crate) drawn:
        std::collections::HashSet<(CompositeProgram, wgpu::RenderPipeline, LayerTier, bool)>,
}

/// Groups drawn layers, in order, into passes, each with the union of its layers' bounds.
///
/// Only [`LayerTier::Small`] layers share a pass, up to `limit`. Batching saves a small layer's
/// pass, barrier and backdrop copy; a large layer would make every batched step run over its
/// area, so it gets its own pass.
pub(crate) fn composite_batches<T>(
    drawn: &[(T, PixelRect, LayerTier)],
    limit: usize,
) -> Vec<(std::ops::Range<usize>, PixelRect)> {
    let mut batches: Vec<(std::ops::Range<usize>, PixelRect)> = Vec::new();
    for (index, (_, bounds, tier)) in drawn.iter().enumerate() {
        match batches.last_mut() {
            Some((range, union))
                if range.len() < limit
                    && *tier == LayerTier::Small
                    && drawn[range.start].2 == LayerTier::Small =>
            {
                range.end = index + 1;
                *union = union.union(*bounds);
            }
            _ => batches.push((index..index + 1, *bounds)),
        }
    }
    batches
}

pub(crate) const COMPOSITE_PASS_COST: EffectCost = EffectCost::fixed(1, 0);
pub(crate) const COMPOSITE_SAMPLE_COST: EffectCost = EffectCost::fixed(1, 0);
pub(crate) const COMPOSITE_BLEND_COST: EffectCost = EffectCost::fixed(0, 6);

pub(crate) fn batch_region(bounds: PixelRect, size: RenderSize) -> PixelRect {
    if under_half(bounds, size) {
        bounds
    } else {
        PixelRect::whole(size)
    }
}

/// Mirrors `filtered_source` in composite.wesl.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn layer_samples(
    visual: LayerTransform,
    texture: RenderSize,
    size: RenderSize,
    max_filter_samples: u32,
) -> u64 {
    let (turn_sin, turn_cos) = libm::sincos(f64::from(visual.rotation_degrees).to_radians());
    let (output_width, output_height) = (f64::from(size.width), f64::from(size.height));
    let (scale_x, scale_y) = (f64::from(visual.scale[0]), f64::from(visual.scale[1]));
    let (texture_width, texture_height) = (f64::from(texture.width), f64::from(texture.height));
    let wanted = |x: f64, y: f64| {
        (libm::hypot(x * texture_width, y * texture_height) - 0.0001)
            .ceil()
            .clamp(1.0, 8.0)
    };
    let wanted_x = wanted(
        turn_cos / output_width / scale_x,
        -turn_sin / output_height / scale_y,
    );
    let wanted_y = wanted(
        turn_sin / output_width / scale_x,
        turn_cos / output_height / scale_y,
    );
    let budget = f64::from(max_filter_samples).clamp(1.0, 64.0);
    let columns = wanted_x.min(budget);
    let rows = wanted_y.min((budget / columns).floor().max(1.0));
    if (columns * rows).is_finite() {
        (columns * rows) as u64
    } else {
        1
    }
}

/// How the intermediate stores a value; the shader rounds to match (`STORED_FORMAT`).
#[derive(Copy, Clone, Debug)]
enum StoredValue {
    /// Kept as computed.
    AsIs,
    /// Rounded to a half float.
    Half,
    /// Rounded to an 8-bit unorm code.
    Unorm8,
}

impl StoredValue {
    fn of(format: wgpu::TextureFormat) -> Self {
        match format {
            wgpu::TextureFormat::Rgba16Float => Self::Half,
            wgpu::TextureFormat::Rgba8Unorm => Self::Unorm8,
            _ => Self::AsIs,
        }
    }

    const fn shader_value(self) -> f64 {
        match self {
            Self::AsIs => 0.0,
            Self::Half => 1.0,
            Self::Unorm8 => 2.0,
        }
    }
}

struct BatchPreparationContext<'a> {
    renderer: &'a crate::Renderer,
    layout: &'a wgpu::BindGroupLayout,
    /// Bound as the first pass's backdrop, which composites over `background` and reads nothing.
    no_backdrop: &'a wgpu::TextureView,
    blend_space: crate::BlendSpace,
    max_filter_samples: u32,
    output_size: RenderSize,
    background: [f32; 4],
}

pub(crate) const LAYER_SLOT_FLOATS: usize = 16;

#[expect(
    clippy::cast_precision_loss,
    reason = "pixel coordinates far below 2^24"
)]
pub(crate) fn layer_slot(
    visual: LayerTransform,
    blend_mode: f32,
    bounds: PixelRect,
) -> [f32; LAYER_SLOT_FLOATS] {
    [
        visual.position[0],
        visual.position[1],
        visual.anchor[0],
        visual.anchor[1],
        visual.scale[0],
        visual.scale[1],
        visual.rotation_degrees.to_radians(),
        visual.opacity,
        blend_mode,
        0.0,
        0.0,
        0.0,
        bounds.x as f32,
        bounds.y as f32,
        (bounds.x + bounds.width) as f32,
        (bounds.y + bounds.height) as f32,
    ]
}

/// Writes a batch's `BatchParams` and binds its textures, filling unused slots with the first
/// layer's. Without `backdrop` the batch composites over the background.
fn prepare_batch(
    context: &BatchPreparationContext<'_>,
    backdrop: Option<&wgpu::TextureView>,
    batch: &[(&CompositeLayer<'_>, PixelRect, LayerTier)],
    uniforms: &mut UniformArenaLease,
) -> Result<OffsetBindGroup<1>, RenderError> {
    debug_assert!(!batch.is_empty() && batch.len() <= COMPOSITE_BATCH_LAYERS);
    let mut values = [0.0_f32; BATCH_UNIFORM_FLOATS];
    #[allow(clippy::cast_precision_loss)]
    let controls = [
        context.blend_space.shader_value(),
        context.max_filter_samples as f32,
        batch.len() as f32,
        if backdrop.is_some() { 0.0 } else { 1.0 },
        context.output_size.width as f32,
        context.output_size.height as f32,
        0.0,
        0.0,
        context.background[0],
        context.background[1],
        context.background[2],
        context.background[3],
    ];
    values[..controls.len()].copy_from_slice(&controls);
    for ((layer, bounds, _), slot) in batch.iter().zip(
        values[controls.len()..]
            .as_chunks_mut::<LAYER_SLOT_FLOATS>()
            .0,
    ) {
        *slot = layer_slot(layer.visual, layer.blend_mode.shader_value(), *bounds);
    }
    let uniform = uniforms.write(bytemuck::cast_slice(&values))?;
    let texture = |slot: usize| {
        let (layer, _, _) = batch.get(slot).unwrap_or(&batch[0]);
        layer.texture
    };
    let mut entries = arrayvec::ArrayVec::<_, { COMPOSITE_BATCH_LAYERS + 2 }>::new();
    entries.extend(
        (0..COMPOSITE_BATCH_LAYERS).map(|slot| wgpu::BindGroupEntry {
            binding: u32::try_from(slot).expect("few layer slots"),
            resource: wgpu::BindingResource::TextureView(texture(slot)),
        }),
    );
    entries.push(wgpu::BindGroupEntry {
        binding: BACKDROP_BINDING,
        resource: wgpu::BindingResource::TextureView(backdrop.unwrap_or(context.no_backdrop)),
    });
    entries.push(wgpu::BindGroupEntry {
        binding: UNIFORM_BINDING,
        resource: uniforms.dynamic_binding(uniform.size()),
    });
    Ok(OffsetBindGroup {
        group: context.renderer.bind_group(&wgpu::BindGroupDescriptor {
            label: Some("alpha2 layer batch bind group"),
            layout: context.layout,
            entries: &entries,
        }),
        offsets: [uniform.dynamic_offset()],
    })
}

/// Clears `target` to `stored`, a value its format holds exactly, so the clear matches what a
/// layer pass writes for the same background.
pub(crate) fn clear_target(
    encoder: &mut wgpu::CommandEncoder,
    target: &wgpu::TextureView,
    stored: [f32; 4],
) {
    let color = stored_color(stored);
    let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("alpha2 layer clear pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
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

#[derive(Copy, Clone)]
pub(crate) struct PassTarget {
    pub(crate) load: wgpu::LoadOp<wgpu::Color>,
    /// Only these pixels are drawn; the whole target when `None`.
    pub(crate) scissor: Option<PixelRect>,
}

impl PassTarget {
    /// Writes every pixel, so previous contents do not matter.
    const WHOLE: Self = Self {
        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
        scissor: None,
    };
}

/// A stored value as a clear color, exact in the target format so no device rounds it.
fn stored_color(stored: [f32; 4]) -> wgpu::Color {
    let [r, g, b, a] = stored.map(f64::from);
    wgpu::Color { r, g, b, a }
}

/// Draws one batch into `target`, full-frame or scissored, after loading or clearing it.
pub(crate) fn encode_batch(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    (bind_group, sampler): (&OffsetBindGroup<1>, &crate::bind_group::LinearSampler),
    target: &wgpu::TextureView,
    PassTarget { load, scissor }: PassTarget,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("alpha2 layer composition pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    bind_group.set(&mut pass, 0);
    sampler.set(&mut pass);
    if let Some(scissor) = scissor {
        if scissor.area() == 0 {
            return;
        }
        pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
    }
    pass.draw(0..3, 0..1);
}

fn copy_region(
    encoder: &mut wgpu::CommandEncoder,
    source: &wgpu::Texture,
    destination: &wgpu::Texture,
    region: PixelRect,
) {
    copy_rect(encoder, source, destination, region, [region.x, region.y]);
}

pub(crate) fn copy_rect(
    encoder: &mut wgpu::CommandEncoder,
    source: &wgpu::Texture,
    destination: &wgpu::Texture,
    region: PixelRect,
    to: [u32; 2],
) {
    let at = |texture, [x, y]: [u32; 2]| wgpu::TexelCopyTextureInfo {
        texture,
        mip_level: 0,
        origin: wgpu::Origin3d { x, y, z: 0 },
        aspect: wgpu::TextureAspect::All,
    };
    encoder.copy_texture_to_texture(
        at(source, [region.x, region.y]),
        at(destination, to),
        wgpu::Extent3d {
            width: region.width,
            height: region.height,
            depth_or_array_layers: 1,
        },
    );
}

/// A rectangle of target pixels.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) struct PixelRect {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl PixelRect {
    /// No pixels; the bounds of a layer that misses the target.
    pub(crate) const EMPTY: Self = Self {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };

    pub(crate) const fn whole(size: RenderSize) -> Self {
        Self {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        }
    }

    pub(crate) fn area(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    pub(crate) fn clamped(rect: alpha2_geometry::IRect, size: RenderSize) -> Self {
        let clamp = |value: i32, most: u32| u32::try_from(value.max(0)).unwrap_or(0).min(most);
        let (x0, y0) = (clamp(rect.x0, size.width), clamp(rect.y0, size.height));
        let (x1, y1) = (clamp(rect.x1, size.width), clamp(rect.y1, size.height));
        if x1 <= x0 || y1 <= y0 {
            return Self::EMPTY;
        }
        Self {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        }
    }

    pub(crate) const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub(crate) fn intersection(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        if right <= x || bottom <= y {
            return Self::EMPTY;
        }
        Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }

    pub(crate) fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }
}

/// Pixels beyond a layer's edges its coverage can still reach. Antialiasing reaches about
/// 1.5 pixels, so this is generous.
const COVERAGE_MARGIN: f64 = 4.0;

/// Target pixels a layer can change: its transformed rectangle widened by [`COVERAGE_MARGIN`]
/// and clamped, or `None` if it misses. Elsewhere coverage is zero.
///
/// Mirrors the shader: source corner `(u, v)` lands at
/// `position * size + R^T ((u, v) - anchor) * scale * size`, with `R` the shader's rotation.
pub(crate) fn layer_bounds(visual: LayerTransform, size: RenderSize) -> Option<PixelRect> {
    let (width, height) = (f64::from(size.width), f64::from(size.height));
    let corners = visual.corners(width, height);
    let fold = |pick: fn(&[f64; 2]) -> f64, extreme: fn(f64, f64) -> f64, start: f64| {
        corners.iter().map(pick).fold(start, extreme)
    };
    let left = (fold(|c| c[0], f64::min, f64::INFINITY) - COVERAGE_MARGIN)
        .floor()
        .max(0.0);
    let top = (fold(|c| c[1], f64::min, f64::INFINITY) - COVERAGE_MARGIN)
        .floor()
        .max(0.0);
    let right = (fold(|c| c[0], f64::max, f64::NEG_INFINITY) + COVERAGE_MARGIN)
        .ceil()
        .min(width);
    let bottom = (fold(|c| c[1], f64::max, f64::NEG_INFINITY) + COVERAGE_MARGIN)
        .ceil()
        .min(height);
    if !(right > left && bottom > top) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(PixelRect {
        x: left as u32,
        y: top as u32,
        width: (right - left) as u32,
        height: (bottom - top) as u32,
    })
}

/// The canvas background as the intermediate stores it (8-bit or half, round to nearest),
/// transparent when absent.
///
/// Both the empty-canvas clear and the first layer pass use this value. Letting the device
/// convert the original can round a tie differently (0.7 is 178.49999 in `f32`), so an empty
/// frame would differ from its neighbour by one code.
pub(crate) fn stored_background(
    background: Option<Color>,
    format: wgpu::TextureFormat,
) -> [f32; 4] {
    let Some(color) = background else {
        return [0.0; 4];
    };
    // Clear values reach the device as `f32`.
    #[allow(clippy::cast_possible_truncation)]
    let channel = |value: f64| {
        let value = value as f32;
        match format {
            wgpu::TextureFormat::Rgba8Unorm => (value.clamp(0.0, 1.0) * 255.0).round() / 255.0,
            wgpu::TextureFormat::Rgba16Float => half::f16::from_f32(value).to_f32(),
            _ => value,
        }
    };
    [
        channel(color.red),
        channel(color.green),
        channel(color.blue),
        channel(color.alpha),
    ]
}

const BACKDROP_BINDING: u32 = 8;
pub(crate) const UNIFORM_BINDING: u32 = 9;

/// Composite pass layout: a texture per layer slot, backdrop and batch uniform.
fn batch_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let mut entries = (0..COMPOSITE_BATCH_LAYERS)
        .map(|slot| texture_entry(u32::try_from(slot).expect("few layer slots"), true))
        .collect::<Vec<_>>();
    entries.push(texture_entry(BACKDROP_BINDING, false));
    entries.push(wgpu::BindGroupLayoutEntry {
        binding: UNIFORM_BINDING,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: batch_uniform_binding(),
        count: None,
    });
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("alpha2 layer batch bind group layout"),
        entries: &entries,
    })
}

/// Sized to the graph's reservation so an oversized `BatchParams` fails pipeline creation
/// instead of overrunning the uniform arena.
fn batch_uniform_binding() -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Uniform,
        has_dynamic_offset: true,
        min_binding_size: std::num::NonZeroU64::new(float_uniform_bytes(BATCH_UNIFORM_FLOATS)),
    }
}

pub(crate) fn texture_entry(binding: u32, filterable: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

pub(crate) fn stored_format_pipeline(
    device: &wgpu::Device,
    [layout, sampler_layout]: [&wgpu::BindGroupLayout; 2],
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    fragment_entry: &str,
    label: &str,
) -> wgpu::RenderPipeline {
    let label = Some(label);
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label,
        bind_group_layouts: &[Some(layout), Some(sampler_layout)],
        immediate_size: 0,
    });
    let constants = [("STORED_FORMAT", StoredValue::of(format).shader_value())];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label,
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment_entry),
            targets: &[Some(format.into())],
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &constants,
                ..wgpu::PipelineCompilationOptions::default()
            },
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

pub(crate) fn validate_visual(visual: LayerTransform) -> Result<(), RenderError> {
    let values = [
        visual.position[0],
        visual.position[1],
        visual.anchor[0],
        visual.anchor[1],
        visual.scale[0],
        visual.scale[1],
        visual.rotation_degrees,
        visual.opacity,
    ];
    if values.into_iter().any(|value| !value.is_finite()) || !(0.0..=1.0).contains(&visual.opacity)
    {
        return Err(RenderError::InvalidVisual);
    }
    Ok(())
}

/// Whether a layer collapses to a line or point and covers no pixel.
///
/// A scale passing through zero is a valid instant, not an error; the transform just has no
/// inverse.
pub(crate) fn is_degenerate(visual: LayerTransform) -> bool {
    visual.scale[0].abs() <= f32::EPSILON || visual.scale[1].abs() <= f32::EPSILON
}

/// Whether a layer has zero opacity and so leaves every pixel unchanged.
///
/// Drawing it would only round the backdrop through the blend space.
pub(crate) fn is_invisible(visual: LayerTransform) -> bool {
    visual.opacity <= 0.0
}
