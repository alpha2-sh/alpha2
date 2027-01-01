//! Rendering of evaluated timeline frames.
//!
//! The renderer knows render graphs, not timelines. This module checks that every source frame
//! of an evaluated [`FrameDesc`] has arrived, compiles it into a [`RenderGraph`] and submits it.

use alpha2_eval::{
    ActiveClip, ActiveComposition, ActiveEffect, ActiveTransition, EvaluatedVisual, FrameDesc,
    GeneratorPlan, SampleContext, ShapesPlan, StepOp, sample_scalar, sample_visual,
};
use alpha2_media::{CancelToken, PixelLayout, SourceId, YuvEncoding};
use alpha2_model::{
    ClipBlendMode, EffectValue, FrameInterpolation, Generator, MaskMode, MatteMode, Rgb, ShapeMask,
    TextStyle,
};
use alpha2_render::{
    BlendMode, CacheIntent, Color, CpuImage, CpuRenderer, EffectCatalog, EffectId, EffectInputs,
    EffectParams, EffectResources, EffectRuntime, FrameSubmitTimings, GENERATOR_EFFECT_ID,
    GraphError, GraphLayer, KEY_MIX_BACKDROP, KEY_MIX_EFFECT_ID, KEY_MIX_MASK, KEY_MIX_OPACITY,
    KEY_MIX_UNMASKED_EFFECT_ID, LayerTransform, MASK_COMBINE_EFFECT_IDS, MASK_COMBINE_NAMES,
    MAX_SHAPE_MASKS, Nv12PlaneTargets, ParamSpec, ParamType, ParamValue, PendingSourceWork,
    PlaneTarget, RenderCacheKey, RenderControls, RenderError, RenderGraph, RenderNodeId,
    RenderNodeKind, RenderSize, RenderedTexture, Renderer, SourceView, TRACK_MATTE_EFFECT_ID,
    Yuv420pReadback, Yuv420pTargets,
};
use alpha2_time::MediaTime;

use crate::TextTexture;
use crate::layout::draw::LaidOut;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

/// Supplies decoded source frames as GPU textures to the renderer.
///
/// Implementations own decode caches and texture lifetimes and lend textures as
/// [`SourceView`]s. Textures must hold premultiplied, sRGB-encoded RGBA in a non-sRGB GPU
/// format, as returned by `Renderer::upload_rgba8` or `Renderer::render_yuv420p`.
pub trait FrameProvider {
    /// Returns a texture for `source` at the requested source timestamp.
    ///
    /// The frame presented at `time`, resolved as [`alpha2_media::Decoder::seek`] does (last
    /// timestamp at or before `time` plus the presentation slack, clamped to the stream).
    ///
    /// `None` means the frame has not arrived; players may hold the previous output while
    /// exporters wait and retry.
    fn texture_for(&self, source: &SourceId, time: MediaTime) -> Option<SourceView<'_>>;

    /// A key for the texture [`Self::texture_for`] returns, promising its pixels depend on
    /// nothing outside the key (content, frame, decode and conversion). Keyed sources let drawn
    /// results be reused ([`alpha2_render::Renderer::set_result_cache_budget`]); the default
    /// `None` disables reuse.
    fn source_key(&self, _source: &SourceId, _time: MediaTime) -> Option<RenderCacheKey> {
        None
    }

    /// Returns presentation work that has not yet been submitted for this
    /// physical source texture. The default covers already-ready textures.
    fn pending_source_work(
        &self,
        _source: &SourceId,
        _time: MediaTime,
    ) -> Option<&PendingSourceWork> {
        None
    }

    /// Returns the frame after the one [`Self::texture_for`] presents at `time`, for a clip or
    /// media node that mixes the two. Asked only once that frame is there. With the default
    /// ([`Following::Last`]) the presented frame is drawn alone.
    fn following_for(&self, _source: &SourceId, _time: MediaTime) -> Following<'_> {
        Following::Last
    }

    /// Ends the frame's work between its steps, with [`RenderError::Stopped`], once cancelled. The
    /// default (`None`) never ends it.
    fn stop(&self) -> Option<&CancelToken> {
        None
    }

    /// Returns the prepared text [`crate::text_key`] names. With the default (none), a frame
    /// showing text fails with [`RenderError::MissingText`].
    fn text(&self, _key: u64) -> Option<TextTexture<'_>> {
        None
    }

    /// How many pixels of a frame of `size` `caption` stands past where its style puts it, over
    /// the cues of lower rows it is shown with. Asked only of a caption that has such cues
    /// ([`alpha2_eval::ActiveCaption::over`]). With the default (none), a frame showing one fails
    /// with [`RenderError::MissingText`].
    fn caption_shift(
        &self,
        _caption: &alpha2_eval::ActiveCaption<'_>,
        _size: RenderSize,
    ) -> Option<f32> {
        None
    }

    /// Returns the prepared layout [`crate::layout_key`] names. With the default (none), a frame
    /// showing a layout fails with [`RenderError::MissingText`].
    fn layout(&self, _key: u128) -> Option<std::sync::Arc<crate::PreparedLayout>> {
        None
    }
}

/// The frame after the one presented at a source time ([`FrameProvider::following_for`]).
#[derive(Clone, Copy, Debug)]
pub enum Following<'a> {
    /// It has not arrived: the source is reported missing, as for a presented frame.
    Pending,
    /// There is none. The presented frame is the source's last, or the provider cannot name the
    /// next one.
    Last,
    /// The frame.
    Frame(FollowingFrame<'a>),
}

/// A frame and when it and the frame before it are presented.
#[derive(Clone, Copy, Debug)]
pub struct FollowingFrame<'a> {
    /// The picture, as [`FrameProvider::texture_for`] lends one.
    pub view: SourceView<'a>,
    /// What [`FrameProvider::source_key`] promises, for this picture.
    pub key: Option<RenderCacheKey>,
    /// What [`FrameProvider::pending_source_work`] returns, for this picture.
    pub pending: Option<&'a PendingSourceWork>,
    /// Presentation time of the frame [`FrameProvider::texture_for`] returns.
    pub presented_at: MediaTime,
    /// Presentation time of this frame, after `presented_at`.
    pub at: MediaTime,
}

/// Outcome of one render attempt when sources may arrive asynchronously.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RenderReport {
    /// Sources whose requested frame was unavailable.
    pub missing_sources: Vec<SourceId>,
}

impl RenderReport {
    /// Returns whether every requested source frame was available.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.missing_sources.is_empty()
    }
}

/// Result of attempting to render one evaluated timeline frame.
#[derive(Debug)]
pub struct FrameRender<I = RenderedTexture> {
    /// Availability information collected before anything is drawn.
    pub report: RenderReport,
    /// Rendered output, absent when one or more source frames are unavailable.
    pub texture: Option<I>,
}

impl<I> FrameRender<I> {
    /// Returns whether a texture was rendered from a complete source set.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.texture.is_some()
    }
}

/// Result of rendering and scheduling one frame for planar YUV420 readback.
#[derive(Debug)]
pub struct FrameYuv420pRender {
    /// Availability information collected before any GPU work is submitted.
    pub report: RenderReport,
    /// Submitted readback, absent when source frames are unavailable.
    pub readback: Option<Yuv420pReadback>,
}

impl FrameYuv420pRender {
    /// Returns whether a complete frame was submitted for readback.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.readback.is_some()
    }
}

/// Result of rendering one frame into caller-owned NV12 plane textures.
#[derive(Debug)]
#[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
pub struct FrameNv12Render {
    /// Availability information collected before any GPU work is submitted.
    pub report: RenderReport,
    /// Whether the pack was submitted; false when a source was missing.
    pub submitted: bool,
}

/// One evaluated frame compiled into a render graph, not yet submitted.
#[derive(Debug)]
pub struct FrameGraph<'a> {
    /// Availability information collected before the graph was built.
    pub report: RenderReport,
    /// The frame's graph, absent when source frames are unavailable.
    pub graph: Option<RenderGraph<'a>>,
    /// Unsubmitted presentation work behind the source textures, folded into the submission.
    pub pending: Vec<&'a PendingSourceWork>,
}

/// Timeline-frame rendering on the GPU [`Renderer`] or the [`alpha2_render::CpuRenderer`].
/// GPU-only readback and encoder paths are in [`GpuFrameRenderer`].
pub trait FrameRenderer: EffectCatalog + RenderControls {
    /// A [`RenderedTexture`] on the GPU, an [`alpha2_render::CpuImage`] on the CPU.
    type Image;

    /// Resolves the textures required by an evaluated frame.
    ///
    /// Performs no fallback; players and exporters apply their own policy.
    #[must_use]
    fn inspect_frame(&self, frame: &FrameDesc, frames: &dyn FrameProvider) -> RenderReport {
        available_textures(frame, frames).0
    }

    /// Compiles one evaluator result into a render graph without drawing.
    ///
    /// An incomplete source set returns its report and no graph.
    ///
    /// # Errors
    /// Returns [`RenderError`] when an effect is unknown or a visual or
    /// caption is invalid.
    fn build_frame_graph<'a>(
        &self,
        size: RenderSize,
        frame: &'a FrameDesc<'a>,
        frames: &'a dyn FrameProvider,
    ) -> Result<FrameGraph<'a>, RenderError>;

    /// Draws a graph from [`Self::build_frame_graph`] with its pending source work.
    ///
    /// # Errors
    /// Returns [`RenderError`] when a pass fails.
    fn render_frame_graph(
        &self,
        graph: &RenderGraph<'_>,
        pending: &[&PendingSourceWork],
    ) -> Result<Self::Image, RenderError>;

    /// Renders one pure evaluator result using sources supplied by the host.
    ///
    /// An incomplete source set returns its report and draws nothing.
    ///
    /// # Errors
    /// Returns [`RenderError`] when a visual or render target is invalid.
    fn render_frame(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
    ) -> Result<FrameRender<Self::Image>, RenderError> {
        let FrameGraph {
            report,
            graph,
            pending,
        } = self.build_frame_graph(size, frame, frames)?;
        let texture = match graph {
            Some(graph) => Some(self.render_frame_graph(&graph, &pending)?),
            None => None,
        };
        Ok(FrameRender { report, texture })
    }

    /// Renders one evaluator result into caller-owned planar YUV420 `targets`.
    ///
    /// An incomplete source set writes nothing. The output size must be even.
    ///
    /// # Errors
    /// Returns [`RenderError`] for an invalid graph or a target too small.
    fn render_frame_into_yuv420p(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        encoding: YuvEncoding,
        targets: &mut Yuv420pTargets<'_>,
    ) -> Result<RenderReport, RenderError>;

    /// [`Self::render_frame_into_yuv420p`] for any `layout`, one target per plane in
    /// [`PixelLayout::planes`] order.
    ///
    /// # Errors
    /// Returns [`RenderError`] for an invalid graph, a picture the layout
    /// cannot subsample, or a target too small.
    fn render_frame_into_planes(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        encoding: YuvEncoding,
        layout: PixelLayout,
        targets: &mut [PlaneTarget<'_>],
    ) -> Result<RenderReport, RenderError>;
}

fn yuv420p_targets<'a>(
    targets: &'a mut [PlaneTarget<'_>],
) -> Result<Yuv420pTargets<'a>, RenderError> {
    let [y, u, v] = targets else {
        return Err(RenderError::TextureReadback(
            alpha2_render::ReadbackFailure::Layout,
        ));
    };
    Ok(Yuv420pTargets {
        y: y.reborrow(),
        u: u.reborrow(),
        v: v.reborrow(),
    })
}

/// GPU frame paths that end on the GPU: an unmapped YUV420 readback or encoder NV12 planes.
pub trait GpuFrameRenderer: FrameRenderer<Image = RenderedTexture> {
    /// Renders and converts to YUV420 in one command buffer.
    ///
    /// An incomplete source set submits nothing. The output size must be even.
    ///
    /// # Errors
    /// Returns [`RenderError`] for invalid graph, target, or YUV layout data.
    fn render_frame_yuv420p(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        encoding: YuvEncoding,
    ) -> Result<FrameYuv420pRender, RenderError>;

    /// Renders one frame for YUV420 readback and reports where the call went.
    ///
    /// Same output as [`GpuFrameRenderer::render_frame_yuv420p`], with stage spans written to
    /// `timings`.
    ///
    /// # Errors
    /// Returns [`RenderError`] for invalid graph, target, or YUV layout data.
    fn render_frame_yuv420p_timed(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        encoding: YuvEncoding,
        timings: &mut FrameSubmitTimings,
    ) -> Result<FrameYuv420pRender, RenderError>;

    /// Renders one frame and reads it back as stored in the same command buffer, for
    /// [`Yuv420pReadback::finish_into_planes`] to pack into `layout`.
    ///
    /// With `timings`, writes its stage spans to them and samples the frame's GPU time, as
    /// [`GpuFrameRenderer::render_frame_yuv420p_timed`] does. An incomplete source set submits
    /// nothing.
    ///
    /// # Errors
    /// Returns [`RenderError`] for an invalid graph or a layout the intermediate cannot hold.
    fn render_frame_layout_readback(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        encoding: YuvEncoding,
        layout: PixelLayout,
        timings: Option<&mut FrameSubmitTimings>,
    ) -> Result<FrameYuv420pRender, RenderError>;

    /// Renders one frame and packs it straight into caller-owned NV12 or P010 plane
    /// textures, with no readback.
    ///
    /// [`GpuFrameRenderer::render_frame_yuv420p_timed`] ending in two textures for a hardware
    /// encoder instead of a staging buffer. An incomplete source set submits nothing.
    ///
    /// # Errors
    /// Returns [`RenderError`] for invalid graph or plane-target data.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    fn render_frame_nv12_timed(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        planes: Nv12PlaneTargets<'_>,
        encoding: YuvEncoding,
        timings: &mut FrameSubmitTimings,
    ) -> Result<FrameNv12Render, RenderError>;
}

/// [`FrameRenderer::build_frame_graph`] for any renderer; only the effect catalog differs.
fn build_frame_graph<'a>(
    catalog: &dyn EffectCatalog,
    size: RenderSize,
    frame: &'a FrameDesc<'a>,
    frames: &'a dyn FrameProvider,
) -> Result<FrameGraph<'a>, RenderError> {
    validate_project_effects(catalog, frame)?;
    let (report, mut available) = available_textures(frame, frames);
    if !report.is_complete() {
        return Ok(FrameGraph {
            report,
            graph: None,
            pending: Vec::new(),
        });
    }
    attach_texts(&mut available, frames, size);
    let captions = caption_layers(frame, frames, size)?;
    let motion = shutter::FrameMotion::new(frame, size);
    let mut graph = RenderGraph::new(size);
    graph.set_stop(frames.stop().cloned());
    let graph = frame_graph(catalog, graph, frame, motion, &available, &captions)?;
    Ok(FrameGraph {
        report,
        graph: Some(graph),
        pending: pending_source_work(&available, frames),
    })
}

impl FrameRenderer for Renderer {
    type Image = RenderedTexture;

    fn build_frame_graph<'a>(
        &self,
        size: RenderSize,
        frame: &'a FrameDesc<'a>,
        frames: &'a dyn FrameProvider,
    ) -> Result<FrameGraph<'a>, RenderError> {
        build_frame_graph(self, size, frame, frames)
    }

    fn render_frame_graph(
        &self,
        graph: &RenderGraph<'_>,
        pending: &[&PendingSourceWork],
    ) -> Result<RenderedTexture, RenderError> {
        self.render_graph(graph, pending)
    }

    fn render_frame_into_yuv420p(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        encoding: YuvEncoding,
        targets: &mut Yuv420pTargets<'_>,
    ) -> Result<RenderReport, RenderError> {
        let render = self.render_frame_yuv420p(size, frame, frames, encoding)?;
        if let Some(readback) = render.readback {
            // A browser maps buffers only on its event loop, which a blocking call never yields to.
            #[cfg(target_arch = "wasm32")]
            {
                drop((readback, targets));
                return Err(RenderError::TextureReadback(
                    alpha2_render::ReadbackFailure::NotMapped,
                ));
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                readback.wait_ready()?;
                readback.finish_into(targets)?;
            }
        }
        Ok(render.report)
    }

    fn render_frame_into_planes(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        encoding: YuvEncoding,
        layout: PixelLayout,
        targets: &mut [PlaneTarget<'_>],
    ) -> Result<RenderReport, RenderError> {
        if layout.is_yuv420p() {
            let mut planes = yuv420p_targets(targets)?;
            return self.render_frame_into_yuv420p(size, frame, frames, encoding, &mut planes);
        }
        let render =
            self.render_frame_layout_readback(size, frame, frames, encoding, layout, None)?;
        if let Some(readback) = render.readback {
            // A browser cannot block on a mapping.
            #[cfg(target_arch = "wasm32")]
            {
                drop((readback, targets));
                return Err(RenderError::TextureReadback(
                    alpha2_render::ReadbackFailure::NotMapped,
                ));
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                readback.wait_ready()?;
                readback.finish_into_planes(targets)?;
            }
        }
        Ok(render.report)
    }
}

impl FrameRenderer for CpuRenderer {
    type Image = Arc<CpuImage>;

    fn build_frame_graph<'a>(
        &self,
        size: RenderSize,
        frame: &'a FrameDesc<'a>,
        frames: &'a dyn FrameProvider,
    ) -> Result<FrameGraph<'a>, RenderError> {
        build_frame_graph(self, size, frame, frames)
    }

    fn render_frame_graph(
        &self,
        graph: &RenderGraph<'_>,
        _pending: &[&PendingSourceWork],
    ) -> Result<Arc<CpuImage>, RenderError> {
        self.execute_graph(graph)
            .map_err(GraphError::into_render_error)
    }

    fn render_frame_into_yuv420p(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        encoding: YuvEncoding,
        targets: &mut Yuv420pTargets<'_>,
    ) -> Result<RenderReport, RenderError> {
        let FrameGraph { report, graph, .. } = self.build_frame_graph(size, frame, frames)?;
        if let Some(graph) = graph {
            self.render_graph_into_yuv420p(&graph, encoding, targets)?;
        }
        Ok(report)
    }

    fn render_frame_into_planes(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        encoding: YuvEncoding,
        layout: PixelLayout,
        targets: &mut [PlaneTarget<'_>],
    ) -> Result<RenderReport, RenderError> {
        if layout.is_yuv420p() {
            let mut planes = yuv420p_targets(targets)?;
            return self.render_frame_into_yuv420p(size, frame, frames, encoding, &mut planes);
        }
        let render = self.render_frame(size, frame, frames)?;
        if let Some(image) = render.texture {
            self.pack_image(&image, encoding, layout, targets)?;
        }
        Ok(render.report)
    }
}

impl GpuFrameRenderer for Renderer {
    fn render_frame_yuv420p(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        encoding: YuvEncoding,
    ) -> Result<FrameYuv420pRender, RenderError> {
        render_frame_yuv420p_measured(self, size, frame, frames, encoding, None)
    }

    fn render_frame_yuv420p_timed(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        encoding: YuvEncoding,
        timings: &mut FrameSubmitTimings,
    ) -> Result<FrameYuv420pRender, RenderError> {
        render_frame_yuv420p_measured(self, size, frame, frames, encoding, Some(timings))
    }

    fn render_frame_layout_readback(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        encoding: YuvEncoding,
        layout: PixelLayout,
        timings: Option<&mut FrameSubmitTimings>,
    ) -> Result<FrameYuv420pRender, RenderError> {
        let mut clock = StageClock::start(timings.is_some());
        let mut collected = FrameSubmitTimings::default();
        let FrameGraph {
            report,
            graph,
            pending,
        } = self.build_frame_graph(size, frame, frames)?;
        collected.graph_build = clock.lap();
        let measure = timings.is_some();
        let readback = match graph {
            Some(graph) => Some(self.render_graph_layout_readback(
                &graph,
                &pending,
                encoding,
                layout,
                measure.then_some(&mut collected),
            )?),
            None => None,
        };
        if let Some(timings) = timings {
            *timings = collected;
        }
        Ok(FrameYuv420pRender { report, readback })
    }

    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    fn render_frame_nv12_timed(
        &self,
        size: RenderSize,
        frame: &FrameDesc,
        frames: &dyn FrameProvider,
        planes: Nv12PlaneTargets<'_>,
        encoding: YuvEncoding,
        timings: &mut FrameSubmitTimings,
    ) -> Result<FrameNv12Render, RenderError> {
        let mut clock = StageClock::start(true);
        let mut collected = FrameSubmitTimings::default();
        let FrameGraph {
            report,
            graph,
            pending,
        } = self.build_frame_graph(size, frame, frames)?;
        collected.graph_build = clock.lap();
        let submitted = graph.is_some();
        if let Some(graph) = graph {
            self.render_graph_nv12_timed(&graph, &pending, planes, encoding, &mut collected)?;
        }
        *timings = collected;
        Ok(FrameNv12Render { report, submitted })
    }
}

fn render_frame_yuv420p_measured(
    renderer: &Renderer,
    size: RenderSize,
    frame: &FrameDesc,
    frames: &dyn FrameProvider,
    encoding: YuvEncoding,
    timings: Option<&mut FrameSubmitTimings>,
) -> Result<FrameYuv420pRender, RenderError> {
    let measure = timings.is_some();
    let mut clock = StageClock::start(measure);
    let mut collected = FrameSubmitTimings::default();
    let FrameGraph {
        report,
        graph,
        pending,
    } = renderer.build_frame_graph(size, frame, frames)?;
    collected.graph_build = clock.lap();
    let readback = match graph {
        Some(graph) if measure => {
            Some(renderer.render_graph_yuv420p_timed(&graph, &pending, encoding, &mut collected)?)
        }
        Some(graph) => Some(renderer.render_graph_yuv420p(&graph, &pending, encoding)?),
        None => None,
    };
    if let Some(timings) = timings {
        *timings = collected;
    }
    Ok(FrameYuv420pRender { report, readback })
}

/// A lap timer that reads no clock unless a caller asked for timings.
#[derive(Copy, Clone)]
struct StageClock(Option<Instant>);

impl StageClock {
    fn start(enabled: bool) -> Self {
        Self(enabled.then(Instant::now))
    }

    fn lap(&mut self) -> Duration {
        let Some(mark) = self.0 else {
            return Duration::ZERO;
        };
        let now = Instant::now();
        self.0 = Some(now);
        now.duration_since(mark)
    }
}

fn validate_project_effects(
    renderer: &dyn EffectCatalog,
    frame: &FrameDesc,
) -> Result<(), RenderError> {
    require_effects(renderer, frame_effects(frame)).map_err(|_| RenderError::UnknownEffect)
}

/// Every effect `frame` draws, by id and version.
fn frame_effects<'a>(frame: &'a FrameDesc) -> impl Iterator<Item = (&'a str, u32)> {
    let drawn = || frame.visual.iter().filter(|clip| clip.drawn);
    let composition_effects = drawn()
        .flat_map(|clip| clip.composition.into_iter().chain(clip.source_composition))
        .flat_map(|composition| composition.plan().effects())
        .map(|effect| (effect.id.as_str(), effect.version));
    let generator_effects = drawn().filter_map(|clip| match clip.generator {
        Some(Generator::Effect { effect })
            if clip
                .composition
                .is_none_or(|composition| composition.plan().draws_clip()) =>
        {
            Some((effect.id.as_str(), effect.version))
        }
        _ => None,
    });
    let transition_effects = frame
        .transitions
        .iter()
        .map(|transition| (transition.effect.id(), transition.effect.version()));
    composition_effects
        .chain(transition_effects)
        .chain(generator_effects)
}

/// Checks that `renderer` draws every effect `frame` uses, naming the first missing one
/// (unlike the [`RenderError`] that [`FrameRenderer`] returns).
///
/// # Errors
/// Returns [`crate::EngineError::UnregisteredEffect`].
pub fn check_frame_effects<C: EffectCatalog + ?Sized>(
    renderer: &C,
    frame: &FrameDesc,
) -> Result<(), crate::EngineError> {
    require_effects(renderer, frame_effects(frame))
}

pub(crate) fn require_effects<'a, C: EffectCatalog + ?Sized>(
    renderer: &C,
    effects: impl IntoIterator<Item = (&'a str, u32)>,
) -> Result<(), crate::EngineError> {
    for (effect, version) in effects {
        if renderer.project_effect_id(effect, version).is_none() {
            return Err(crate::EngineError::UnregisteredEffect {
                effect: effect.to_owned(),
                version,
            });
        }
    }
    Ok(())
}

fn pending_source_work<'a>(
    available: &[(&ActiveClip, ClipFrames<'a>)],
    frames: &'a dyn FrameProvider,
) -> Vec<&'a PendingSourceWork> {
    let mut work = Vec::new();
    for (clip, textures) in available {
        let mixes = !clip.frame_interpolation.is_hold();
        if let Some(frame) = textures.source {
            work.extend(frames.pending_source_work(clip.source_id, clip.source_time));
            if mixes {
                work.extend(frame.following_work());
            }
        }
        for (composition, media) in [
            (clip.composition, &textures.media),
            (clip.source_composition, &textures.source_media),
        ] {
            let Some(composition) = composition else {
                continue;
            };
            for (step, source, time, interpolation) in composition.media() {
                work.extend(frames.pending_source_work(source, time));
                if !interpolation.is_hold() {
                    work.extend(following_work(media, step));
                }
            }
        }
        for (step, time) in shifted_frames(clip) {
            work.extend(frames.pending_source_work(clip.source_id, time));
            if mixes {
                work.extend(following_work(&textures.media, step));
            }
        }
    }
    work
}

fn shifted_frames<'c>(clip: &'c ActiveClip<'_>) -> impl Iterator<Item = (usize, MediaTime)> + 'c {
    clip.composition
        .filter(|_| clip.has_host_picture())
        .into_iter()
        .flat_map(|composition| composition.shifted_clips())
        .filter_map(|(step, time)| Some((step, time?)))
}

fn following_work<'t>(
    media: &[Option<StepFrame<'t>>],
    step: usize,
) -> Option<&'t PendingSourceWork> {
    match media.get(step)? {
        Some(StepFrame::Media(frame)) => frame.following_work(),
        _ => None,
    }
}

#[derive(Copy, Clone, Debug)]
struct Frame<'t> {
    view: SourceView<'t>,
    key: Option<RenderCacheKey>,
    mix: Option<FrameMix<'t>>,
}

#[derive(Copy, Clone, Debug)]
struct FrameMix<'t> {
    following: FollowingFrame<'t>,
    weight: f32,
}

impl<'t> FrameMix<'t> {
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "a weight in the unit interval"
    )]
    fn at(following: FollowingFrame<'t>, time: MediaTime) -> Option<Self> {
        let span = following
            .at
            .ticks()
            .checked_sub(following.presented_at.ticks())?;
        let into = time.ticks().checked_sub(following.presented_at.ticks())?;
        if span <= 0 || into <= 0 {
            return None;
        }
        let weight = (into as f64 / span as f64).min(1.0) as f32;
        (weight > 0.0).then_some(Self { following, weight })
    }
}

impl<'t> Frame<'t> {
    fn add_to(self, graph: &mut RenderGraph<'t>) -> Result<RenderNodeId, RenderError> {
        let presented = keyed_source(graph, self.view, self.key);
        let Some(mix) = self.mix else {
            return Ok(presented);
        };
        let following = keyed_source(graph, mix.following.view, mix.following.key);
        let weighted = |source, opacity| {
            let mut layer = identity_layer(source);
            layer.visual.opacity = opacity;
            layer.blend_mode = BlendMode::PlusLighter;
            layer
        };
        graph
            .add_composite(vec![
                weighted(presented, 1.0 - mix.weight),
                weighted(following, mix.weight),
            ])
            .map_err(GraphError::into_render_error)
    }

    fn following_work(self) -> Option<&'t PendingSourceWork> {
        self.mix?.following.pending
    }
}

/// A text generator's prepared texture, placed on a transparent canvas-sized picture.
#[derive(Copy, Clone, Debug)]
struct PlacedText<'t> {
    texture: TextTexture<'t>,
    visual: LayerTransform,
}

impl<'t> PlacedText<'t> {
    fn add_to(self, graph: &mut RenderGraph<'t>) -> Result<RenderNodeId, RenderError> {
        let layer = text_layer(graph, self.texture, self.visual, 1.0)?;
        graph
            .add_composite(vec![layer])
            .map_err(GraphError::into_render_error)
    }
}

fn keyed_source<'t>(
    graph: &mut RenderGraph<'t>,
    view: SourceView<'t>,
    key: Option<RenderCacheKey>,
) -> RenderNodeId {
    match key {
        Some(key) => graph.add_source_with_key(view, key),
        None => graph.add_source(view),
    }
}

pub(crate) fn text_layer<'t>(
    graph: &mut RenderGraph<'t>,
    texture: TextTexture<'t>,
    visual: LayerTransform,
    shadow_scale: f32,
) -> Result<GraphLayer, RenderError> {
    let glyphs = keyed_source(graph, texture.texture, texture.cache_key);
    let casters = texture
        .casters
        .iter()
        .filter(|caster| !caster.shadows.is_empty())
        .collect::<Vec<_>>();
    let bleed = texture.bleed.map(|bleed| {
        let scene = bleed.scene(visual, [texture.width, texture.height], graph.size());
        identity_layer(graph.add_vector(Arc::new(scene)))
    });
    if texture.shadows.is_empty() && casters.is_empty() {
        let layer = GraphLayer {
            source: glyphs,
            visual,
            blend_mode: BlendMode::Normal,
        };
        let Some(bleed) = bleed else {
            return Ok(layer);
        };
        let look = graph
            .add_composite(vec![bleed, layer])
            .map_err(GraphError::into_render_error)?;
        return Ok(identity_layer(look));
    }
    let placed = graph
        .add_composite(vec![GraphLayer {
            source: glyphs,
            visual,
            blend_mode: BlendMode::Normal,
        }])
        .map_err(GraphError::into_render_error)?;
    let mut layers = Vec::with_capacity(texture.shadows.len() + 3);
    layers.extend(bleed);
    if let Some((background, key)) = texture.background {
        layers.push(GraphLayer {
            source: keyed_source(graph, background, key),
            visual,
            blend_mode: BlendMode::Normal,
        });
    }
    if texture.casters.is_empty() {
        for shadow in texture.shadows.iter().rev() {
            let shadow = shadow.scaled(shadow_scale);
            let cast = graph
                .add_shadow(placed, shadow.offset, shadow.sigma, shadow.color)
                .map_err(GraphError::into_render_error)?;
            layers.push(identity_layer(cast));
        }
    }
    for caster in casters {
        let plane = keyed_source(graph, caster.texture, caster.cache_key);
        let plane = graph
            .add_composite(vec![GraphLayer {
                source: plane,
                visual,
                blend_mode: BlendMode::Normal,
            }])
            .map_err(GraphError::into_render_error)?;
        for shadow in caster.shadows.iter().rev() {
            let shadow = shadow.scaled(shadow_scale);
            let cast = graph
                .add_shadow(plane, shadow.offset, shadow.sigma, shadow.color)
                .map_err(GraphError::into_render_error)?;
            layers.push(identity_layer(cast));
        }
    }
    layers.push(identity_layer(placed));
    let look = graph
        .add_composite(layers)
        .map_err(GraphError::into_render_error)?;
    Ok(identity_layer(look))
}

#[derive(Clone, Debug)]
enum StepFrame<'t> {
    Media(Frame<'t>),
    Text(PlacedText<'t>),
    Layout(LaidOut<'t>),
}

/// The host-supplied frames one visual clip draws.
#[derive(Clone, Debug, Default)]
struct ClipFrames<'t> {
    /// Index in [`FrameDesc::visual`], which [`alpha2_eval::ActiveCaption::layers_below`]
    /// counts in (drawn clips are only a subset).
    layer: usize,
    /// The clip's own source frame; `None` when the source is generated or not shown.
    source: Option<Frame<'t>>,
    /// The text of the clip's text generator source, once prepared.
    text: Option<PlacedText<'t>>,
    /// The clip's layout generator source, once prepared.
    layout: Option<LaidOut<'t>>,
    /// Per-step frame or text by step index; `None` for other steps.
    media: Vec<Option<StepFrame<'t>>>,
    /// The same for the clip's composition source.
    source_media: Vec<Option<StepFrame<'t>>>,
}

/// Each visual clip with its source frames. A missing frame is reported and its clip left out.
fn available_textures<'frame, 'eval, 'texture>(
    frame: &'frame FrameDesc<'eval>,
    frames: &'texture dyn FrameProvider,
) -> (
    RenderReport,
    Vec<(&'frame ActiveClip<'eval>, ClipFrames<'texture>)>,
) {
    let mut report = RenderReport::default();
    let mut available = Vec::with_capacity(frame.visual.len());
    let mut lookup = |source: &SourceId, time, interpolation: FrameInterpolation| {
        let mut texture = frames.texture_for(source, time);
        let mut mix = None;
        if texture.is_some() && !interpolation.is_hold() {
            match frames.following_for(source, time) {
                Following::Pending => texture = None,
                Following::Last => {}
                Following::Frame(following) => mix = FrameMix::at(following, time),
            }
        }
        if texture.is_none() && !report.missing_sources.contains(source) {
            report.missing_sources.push(source.clone());
        }
        texture.map(|view| Frame {
            view,
            key: frames.source_key(source, time),
            mix,
        })
    };
    for (layer, clip) in frame.visual.iter().enumerate() {
        if !clip.drawn {
            continue;
        }
        let mut textures = ClipFrames {
            layer,
            ..ClipFrames::default()
        };
        let mut complete = true;
        if clip.needs_source() {
            textures.source = lookup(clip.source_id, clip.source_time, clip.frame_interpolation);
            complete &= textures.source.is_some();
        }
        for (composition, media) in [
            (clip.composition, &mut textures.media),
            (clip.source_composition, &mut textures.source_media),
        ] {
            let Some(composition) = composition else {
                continue;
            };
            *media = vec![None; composition.plan().steps.len()];
            for (step, source, time, interpolation) in composition.media() {
                media[step] = lookup(source, time, interpolation).map(StepFrame::Media);
                complete &= media[step].is_some();
            }
        }
        for (step, time) in shifted_frames(clip) {
            textures.media[step] =
                lookup(clip.source_id, time, clip.frame_interpolation).map(StepFrame::Media);
            complete &= textures.media[step].is_some();
        }
        if complete {
            available.push((clip, textures));
        }
    }
    (report, available)
}

/// Attaches prepared text and layouts to each available clip. Missing ones are left for the
/// graph to report.
fn attach_texts<'t>(
    available: &mut [(&ActiveClip<'_>, ClipFrames<'t>)],
    frames: &'t dyn FrameProvider,
    size: RenderSize,
) {
    let laid_out = |plan: Option<&GeneratorPlan>, time: MediaTime| {
        let plan = plan?.layout()?;
        let layout = frames.layout(crate::layout_key(plan.evaluate(time).key, size))?;
        LaidOut::attach(layout, frames)
    };
    let lookup = |generator: &Generator, time: MediaTime| match generator {
        Generator::Text { text, style } => frames
            .text(alpha2_layout::animated_text_key(
                text,
                style,
                crate::text::picture(size),
                time,
            ))
            .map(|texture| PlacedText {
                texture,
                visual: text_placement(texture, style, size),
            }),
        _ => None,
    };
    for (clip, textures) in available {
        textures.text = clip
            .generator
            .and_then(|generator| lookup(generator, clip.source_time));
        textures.layout = laid_out(clip.plan, clip.source_time);
        for (step, time) in clip
            .composition
            .iter()
            .flat_map(ActiveComposition::shifted_clips)
        {
            let (Some(time), Some(slot)) = (time, textures.media.get_mut(step)) else {
                continue;
            };
            *slot = match clip.generator {
                Some(Generator::Layout { .. }) => laid_out(clip.plan, time).map(StepFrame::Layout),
                Some(generator) => lookup(generator, time).map(StepFrame::Text),
                None => continue,
            };
        }
        for (composition, media) in [
            (clip.composition, &mut textures.media),
            (clip.source_composition, &mut textures.source_media),
        ] {
            let Some(composition) = composition else {
                continue;
            };
            let plan = composition.plan();
            for ((index, step), slot) in plan.steps.iter().enumerate().zip(media.iter_mut()) {
                let Some(time) = step
                    .op
                    .clock()
                    .map(|clock| clock.source_time(plan.step_time(index, composition.time())))
                else {
                    continue;
                };
                match &step.op {
                    StepOp::Generator {
                        generator, plan, ..
                    } if matches!(**generator, Generator::Layout { .. }) => {
                        *slot = laid_out(plan.as_deref(), time).map(StepFrame::Layout);
                    }
                    StepOp::Generator { generator, .. } => {
                        *slot = lookup(generator, time).map(StepFrame::Text);
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Places prepared text at its pixel size with its anchor at the style position.
fn text_placement(texture: TextTexture<'_>, style: &TextStyle, size: RenderSize) -> LayerTransform {
    #[allow(clippy::cast_precision_loss)]
    let scale = [
        texture.width as f32 / size.width as f32,
        texture.height as f32 / size.height as f32,
    ];
    LayerTransform {
        position: [style.position.x, style.position.y],
        anchor: [
            box_anchor(
                style.anchor.x,
                texture.width,
                texture.margin[0],
                texture.margin[2],
            ),
            box_anchor(
                style.anchor.y,
                texture.height,
                texture.margin[1],
                texture.margin[3],
            ),
        ],
        scale,
        rotation_degrees: 0.0,
        opacity: 1.0,
    }
}

/// A prepared caption and where it goes in the layer stack.
struct CaptionLayer<'a> {
    /// Visual clips under it, drawn or not.
    layers_below: usize,
    texture: TextTexture<'a>,
    visual: LayerTransform,
}

fn caption_graph_layer<'a>(
    graph: &mut RenderGraph<'a>,
    caption: &CaptionLayer<'a>,
) -> Result<GraphLayer, RenderError> {
    let layer = text_layer(graph, caption.texture, caption.visual, 1.0)?;
    if graph.node_kind(layer.source) != Some(RenderNodeKind::Source) {
        graph
            .set_cache_intent(layer.source, CacheIntent::Auto)
            .map_err(GraphError::into_render_error)?;
    }
    Ok(layer)
}

fn caption_layers<'a>(
    frame: &FrameDesc,
    frames: &'a dyn FrameProvider,
    size: RenderSize,
) -> Result<Vec<CaptionLayer<'a>>, RenderError> {
    frame
        .captions
        .iter()
        .map(|caption| {
            let texture = frames
                .text(alpha2_layout::animated_text_key(
                    caption.text,
                    caption.style,
                    crate::text::picture(size),
                    caption.local_time,
                ))
                .ok_or(RenderError::MissingText)?;
            let mut visual = text_placement(texture, caption.style, size);
            if !caption.over.is_empty() {
                let shift = frames
                    .caption_shift(caption, size)
                    .ok_or(RenderError::MissingText)?;
                #[expect(clippy::cast_precision_loss, reason = "a picture side")]
                let height = size.height as f32;
                visual.position[1] += if crate::caption_stack::grows_up(caption.style) {
                    -shift / height
                } else {
                    shift / height
                };
            }
            Ok(CaptionLayer {
                layers_below: caption.layers_below,
                visual,
                texture,
            })
        })
        .collect()
}

#[allow(clippy::cast_precision_loss)]
fn box_anchor(anchor: f32, extent: u32, before: u32, after: u32) -> f32 {
    if before == 0 && after == 0 {
        return anchor;
    }
    let inner = extent.saturating_sub(before.saturating_add(after)) as f32;
    (before as f32 + anchor * inner) / extent as f32
}

#[allow(clippy::cast_precision_loss)]
fn frame_runtime(frame: &FrameDesc, size: RenderSize) -> EffectRuntime {
    let ratio = size.width as f32 / size.height as f32;
    let scale = frame.canvas.map_or(1.0, |(width, height)| {
        size.width.min(size.height) as f32 / width.min(height).max(1) as f32
    });
    EffectRuntime {
        time: frame.time,
        ratio,
        scale,
        ..EffectRuntime::default()
    }
}

fn frame_graph<'a>(
    renderer: &dyn EffectCatalog,
    mut graph: RenderGraph<'a>,
    frame: &'a FrameDesc<'a>,
    motion: shutter::FrameMotion,
    available: &[(&'a ActiveClip<'a>, ClipFrames<'a>)],
    captions: &[CaptionLayer<'a>],
) -> Result<RenderGraph<'a>, RenderError> {
    let size = graph.size();
    graph.set_longest_side(renderer.longest_side());
    if !renderer.stores_half_floats() {
        graph.keep_blurs_at_full_size();
    }
    graph.set_blend_space(match frame.blend_space {
        alpha2_model::BlendSpace::LinearLight => alpha2_render::BlendSpace::LinearLight,
        alpha2_model::BlendSpace::SrgbEncoded => alpha2_render::BlendSpace::SrgbEncoded,
    });
    let runtime = frame_runtime(frame, size);
    let (mut nodes, mut inputs) =
        clip_inputs(renderer, &mut graph, frame, available, (runtime, motion))?;
    let background = background_color(frame.background);
    let suppressed = fold_transitions(frame, available, &mut nodes, &mut inputs)?;
    let mut layers = Vec::with_capacity(available.len() + captions.len());
    let mut captions = captions.iter().peekable();
    for (clip, textures) in available {
        // Captions on earlier tracks; undrawn clips do not move them.
        while let Some(caption) = captions.next_if(|caption| caption.layers_below <= textures.layer)
        {
            layers.push(caption_graph_layer(&mut graph, caption)?);
        }
        if clip.is_matte || suppressed.contains(clip.clip_id) {
            continue;
        }
        let index = *nodes.get(clip.clip_id).ok_or(RenderError::InvalidGraph)?;
        match inputs[index].kind {
            FrameInputKind::Layer(layer) => {
                layers.push(layer);
                continue;
            }
            FrameInputKind::Adjustment { .. } if changes_nothing(clip, frame.time, motion) => {
                continue;
            }
            FrameInputKind::Adjustment { .. } => {
                let backdrop = graph
                    .add_composite_over(std::mem::take(&mut layers), background)
                    .map_err(GraphError::into_render_error)?;
                let scene = adjusted_scene(
                    renderer,
                    &mut graph,
                    (clip, textures),
                    backdrop,
                    (frame.time, runtime, motion),
                )?;
                layers.push(identity_layer(scene));
                continue;
            }
            FrameInputKind::Transition { .. } => {}
        }
        // Normal transitions operate on isolated, transformed layers. Artistic modes need the
        // same backdrop on both sides: transition their composed scenes, then replace that
        // backdrop exactly once.
        let uses_backdrop = inputs[index].uses_backdrop;
        let backdrop = if uses_backdrop {
            layers.as_slice()
        } else {
            &[]
        };
        // The background is part of that backdrop, so blending matches outside transitions.
        let source = compile_frame_input(
            &mut graph,
            &inputs,
            index,
            &Backdrop {
                layers: backdrop,
                background: uses_backdrop.then_some(background),
            },
            (available, frame.time, runtime, motion),
            renderer,
        )?;
        if uses_backdrop {
            layers.clear();
        }
        layers.push(identity_layer(source));
    }
    for caption in captions {
        layers.push(caption_graph_layer(&mut graph, caption)?);
    }
    let output = graph
        .add_composite_over(layers, background)
        .map_err(GraphError::into_render_error)?;
    graph
        .set_output(output)
        .map_err(GraphError::into_render_error)?;
    graph
        .set_cache_intent(output, CacheIntent::Auto)
        .map_err(GraphError::into_render_error)?;
    Ok(graph)
}

type ClipInputs<'a> = (
    HashMap<&'a alpha2_model::ClipId, usize>,
    Vec<FrameInput<'a>>,
);

fn clip_inputs<'a>(
    renderer: &dyn EffectCatalog,
    graph: &mut RenderGraph<'a>,
    frame: &'a FrameDesc<'a>,
    available: &[(&'a ActiveClip<'a>, ClipFrames<'a>)],
    (runtime, motion): (EffectRuntime, shutter::FrameMotion),
) -> Result<ClipInputs<'a>, RenderError> {
    let mut nodes = HashMap::with_capacity(available.len());
    let mut inputs = Vec::with_capacity(available.len() + frame.transitions.len());
    // Each matte's coverage is drawn once however many clips it mattes.
    let mut coverages = HashMap::new();
    for (position, (clip, textures)) in available.iter().enumerate() {
        if clip.is_matte {
            continue;
        }
        if clip.adjustment {
            nodes.insert(clip.clip_id, inputs.len());
            inputs.push(FrameInput {
                kind: FrameInputKind::Adjustment {
                    available: position,
                },
                uses_backdrop: true,
            });
            continue;
        }
        let mut layer = clip_layer(
            renderer,
            graph,
            clip,
            textures,
            (frame.time, runtime, motion),
        )?;
        if let Some(matte) = clip.matte {
            layer = apply_matte(
                renderer,
                graph,
                layer,
                matte,
                available,
                (frame.time, runtime, motion),
                &mut coverages,
            )?;
        }
        nodes.insert(clip.clip_id, inputs.len());
        inputs.push(FrameInput {
            kind: FrameInputKind::Layer(layer),
            uses_backdrop: clip.blend_mode != ClipBlendMode::Normal,
        });
    }
    Ok((nodes, inputs))
}

/// Adds a node per transition of `frame`, each replacing its `to` clip's node, and returns the
/// `from` clips, which are drawn only through a transition.
fn fold_transitions<'a>(
    frame: &'a FrameDesc<'a>,
    available: &[(&'a ActiveClip<'a>, ClipFrames<'a>)],
    nodes: &mut HashMap<&'a alpha2_model::ClipId, usize>,
    inputs: &mut Vec<FrameInput<'a>>,
) -> Result<HashSet<&'a alpha2_model::ClipId>, RenderError> {
    let mut suppressed = HashSet::new();
    let mut fold = |transition: &'a ActiveTransition<'a>| {
        let from = *nodes
            .get(transition.from_clip)
            .ok_or(RenderError::InvalidGraph)?;
        let to = *nodes
            .get(transition.to_clip)
            .ok_or(RenderError::InvalidGraph)?;
        let output = inputs.len();
        inputs.push(FrameInput {
            kind: FrameInputKind::Transition {
                from,
                to,
                transition,
            },
            uses_backdrop: inputs[from].uses_backdrop || inputs[to].uses_backdrop,
        });
        nodes.insert(transition.to_clip, output);
        suppressed.insert(transition.from_clip);
        Ok::<_, RenderError>(())
    };
    if frame.transitions.len() > 1 {
        for index in tournament_order(&frame.transitions, available)? {
            fold(&frame.transitions[index])?;
        }
    } else {
        for transition in &frame.transitions {
            fold(transition)?;
        }
    }
    Ok(suppressed)
}

/// Indices of `transitions` in the order the fold applies them.
///
/// A clip receives all of its incoming transitions, in the order of their `from` clips, before it
/// feeds another, so overlaps of three or more clips draw one picture whatever the list order.
/// Clips are ordered topologically over the edges `from -> to`, ties by frame order.
fn tournament_order(
    transitions: &[ActiveTransition<'_>],
    available: &[(&ActiveClip<'_>, ClipFrames<'_>)],
) -> Result<Vec<usize>, RenderError> {
    let position = |id: &alpha2_model::ClipId| {
        available
            .iter()
            .position(|(clip, _)| clip.clip_id == id)
            .ok_or(RenderError::InvalidGraph)
    };
    let edges = transitions
        .iter()
        .map(|transition| {
            Ok((
                position(transition.from_clip)?,
                position(transition.to_clip)?,
            ))
        })
        .collect::<Result<Vec<_>, RenderError>>()?;
    let mut clips = edges
        .iter()
        .flat_map(|&(from, to)| [from, to])
        .collect::<Vec<_>>();
    clips.sort_unstable();
    clips.dedup();
    let mut incoming = clips
        .iter()
        .map(|clip| edges.iter().filter(|(_, to)| to == clip).count())
        .collect::<Vec<_>>();
    let mut rank = vec![usize::MAX; available.len()];
    for step in 0..clips.len() {
        // A cycle leaves no clip without pending incoming transitions.
        let next = incoming
            .iter()
            .position(|&count| count == 0)
            .ok_or(RenderError::InvalidGraph)?;
        incoming[next] = usize::MAX;
        rank[clips[next]] = step;
        let feeds = edges.iter().filter(|(from, _)| *from == clips[next]);
        for target in feeds.filter_map(|(_, to)| clips.binary_search(to).ok()) {
            incoming[target] -= 1;
        }
    }
    let mut order = (0..transitions.len()).collect::<Vec<_>>();
    order.sort_by_key(|&index| (rank[edges[index].1], rank[edges[index].0]));
    Ok(order)
}

const fn cache_intent(intent: alpha2_model::CacheIntent) -> CacheIntent {
    match intent {
        alpha2_model::CacheIntent::Auto => CacheIntent::Auto,
        alpha2_model::CacheIntent::Pin => CacheIntent::Pin,
        alpha2_model::CacheIntent::Bypass => CacheIntent::Bypass,
    }
}

/// `layer` kept where `matte` says, the matte clip drawn only into it.
fn apply_matte<'a, 'c>(
    renderer: &dyn EffectCatalog,
    graph: &mut RenderGraph<'a>,
    mut layer: GraphLayer,
    matte: &'c alpha2_model::Matte,
    available: &[(&'a ActiveClip<'a>, ClipFrames<'a>)],
    (time, runtime, motion): (MediaTime, EffectRuntime, shutter::FrameMotion),
    coverages: &mut HashMap<&'c alpha2_model::ClipId, RenderNodeId>,
) -> Result<GraphLayer, RenderError> {
    let source = available
        .iter()
        .find(|(candidate, _)| candidate.clip_id == &matte.source);
    match source {
        Some((source, textures)) => {
            let coverage = if let Some(coverage) = coverages.get(&matte.source) {
                *coverage
            } else {
                let matte_layer =
                    clip_layer(renderer, graph, source, textures, (time, runtime, motion))?;
                let coverage = alone(graph, matte_layer)?;
                coverages.insert(&matte.source, coverage);
                coverage
            };
            layer = matted_layer(graph, layer, coverage, matte.mode, runtime)?;
        }
        // An inactive matte hides the clip (or shows it fully when inverted). A hidden clip keeps
        // its node so a transition can still name it.
        None if is_inverted(matte.mode) => {}
        None => layer.visual.opacity = 0.0,
    }
    Ok(layer)
}

fn changes_nothing(clip: &ActiveClip<'_>, time: MediaTime, motion: shutter::FrameMotion) -> bool {
    clip.composition.is_none_or(|composition| {
        let plan = composition.plan();
        plan.steps
            .get(plan.output)
            .is_some_and(|step| step.op == StepOp::Clip)
    }) || clip_placement(clip, time, motion).is_none_or(|placement| placement.is_invisible())
}

fn clip_placement(
    clip: &ActiveClip<'_>,
    time: MediaTime,
    motion: shutter::FrameMotion,
) -> Option<shutter::Placement> {
    let sampled = clip.motion.map(|properties| shutter::Motion {
        properties,
        time,
        aspect: motion.aspect(),
        context: &clip.data,
    });
    Some(motion.placement(clip.visual?, sampled))
}

fn adjusted_scene<'a>(
    renderer: &dyn EffectCatalog,
    graph: &mut RenderGraph<'a>,
    (clip, textures): (&'a ActiveClip<'a>, &ClipFrames<'a>),
    backdrop: RenderNodeId,
    (time, runtime, motion): (MediaTime, EffectRuntime, shutter::FrameMotion),
) -> Result<RenderNodeId, RenderError> {
    let placed = clip_placement(clip, time, motion).ok_or(RenderError::InvalidVisual)?;
    let composition = clip.composition.ok_or(RenderError::InvalidGraph)?;
    let mut adjusted = plan_node(
        renderer,
        graph,
        composition,
        &textures.media,
        ClipStep::Backdrop(backdrop),
        (runtime, motion),
    )?;
    if clip.blend_mode != ClipBlendMode::Normal {
        adjusted = graph
            .add_composite(vec![
                identity_layer(backdrop),
                GraphLayer {
                    blend_mode: blend_mode(clip.blend_mode),
                    ..identity_layer(adjusted)
                },
            ])
            .map_err(GraphError::into_render_error)?;
    }
    let coverage = |graph: &mut RenderGraph<'a>| {
        let frame = fill_node(graph, &OPAQUE_WHITE, runtime);
        mask_node(graph, frame, clip.masks, time, runtime, &clip.data)
    };
    let (mask, opacity) = match placed {
        shutter::Placement::Plain(visual) => {
            let placement = LayerTransform {
                opacity: 1.0,
                ..layer_transform(visual)
            };
            let mask = if clip.masks.is_empty() && placement == identity_layer(backdrop).visual {
                None
            } else {
                let cut = coverage(graph)?;
                Some(
                    graph
                        .add_composite(vec![GraphLayer {
                            visual: placement,
                            ..identity_layer(cut)
                        }])
                        .map_err(GraphError::into_render_error)?,
                )
            };
            (mask, visual.opacity.clamp(0.0, 1.0))
        }
        averaged @ shutter::Placement::Averaged(_) => {
            let cut = coverage(graph)?;
            let (covered, opacity) = averaged.node_under_opacity(graph, cut)?;
            (Some(covered), opacity)
        }
    };
    if let Some(mask) = mask {
        graph
            .set_cache_intent(mask, CacheIntent::Auto)
            .map_err(GraphError::into_render_error)?;
    }
    let scene = if mask.is_none() && opacity >= 1.0 {
        adjusted
    } else {
        key_mix_node(graph, adjusted, backdrop, mask, opacity, runtime)?
    };
    let intent = cache_intent(clip.cache);
    if intent == CacheIntent::Bypass || graph.node_kind(scene) != Some(RenderNodeKind::Source) {
        graph
            .set_cache_intent(scene, intent)
            .map_err(GraphError::into_render_error)?;
    }
    Ok(scene)
}

static OPAQUE_WHITE: alpha2_model::Paint = alpha2_model::Paint::Solid {
    color: alpha2_model::Rgba::new(1.0, 1.0, 1.0, 1.0),
};

fn background_color(background: Option<Rgb>) -> Color {
    background.map_or(Color::rgba(0.0, 0.0, 0.0, 0.0), |background| {
        Color::rgba(
            f64::from(background.red),
            f64::from(background.green),
            f64::from(background.blue),
            1.0,
        )
    })
}

struct FrameInput<'a> {
    kind: FrameInputKind<'a>,
    uses_backdrop: bool,
}

fn clip_layer<'a>(
    renderer: &dyn EffectCatalog,
    graph: &mut RenderGraph<'a>,
    clip: &'a ActiveClip<'a>,
    textures: &ClipFrames<'a>,
    (time, runtime, motion): (MediaTime, EffectRuntime, shutter::FrameMotion),
) -> Result<GraphLayer, RenderError> {
    let mut source = match clip.composition {
        None => clip_picture(renderer, graph, clip, textures, (runtime, motion))?,
        Some(composition) => plan_node(
            renderer,
            graph,
            composition,
            &textures.media,
            ClipStep::Picture(clip, textures),
            (runtime, motion),
        )?,
    };
    if !clip.masks.is_empty() {
        source = mask_node(graph, source, clip.masks, time, runtime, &clip.data)?;
    }
    // Cache the finished clip picture: layers above change often and everything below is in its
    // key. A bare source frame is already the host's, so only a bypass applies to it.
    let intent = cache_intent(clip.cache);
    if intent == CacheIntent::Bypass || graph.node_kind(source) != Some(RenderNodeKind::Source) {
        graph
            .set_cache_intent(source, intent)
            .map_err(GraphError::into_render_error)?;
    }
    if let Some(correction) = clip.correction {
        source = graph
            .add_composite(vec![GraphLayer {
                source,
                visual: correction_transform(correction),
                blend_mode: BlendMode::Normal,
            }])
            .map_err(GraphError::into_render_error)?;
    }
    clip_placement(clip, time, motion)
        .ok_or(RenderError::InvalidVisual)?
        .layer(graph, source, blend_mode(clip.blend_mode))
}

fn clip_picture<'a>(
    renderer: &dyn EffectCatalog,
    graph: &mut RenderGraph<'a>,
    clip: &'a ActiveClip<'a>,
    textures: &ClipFrames<'a>,
    (runtime, motion): (EffectRuntime, shutter::FrameMotion),
) -> Result<RenderNodeId, RenderError> {
    if let Some(source) = clip.source_composition {
        // A composition source's plan has no clip steps.
        return plan_node(
            renderer,
            graph,
            source,
            &textures.source_media,
            ClipStep::Unbound,
            (runtime, motion),
        );
    }
    match (clip.generator, textures.source) {
        (Some(Generator::Text { .. }), _) => {
            textures.text.ok_or(RenderError::MissingText)?.add_to(graph)
        }
        (Some(Generator::Layout { .. }), _) => textures
            .layout
            .as_ref()
            .ok_or(RenderError::MissingText)?
            .add_to(graph, &[]),
        (Some(Generator::Shapes { .. }), _) => {
            let plan = clip
                .plan
                .and_then(GeneratorPlan::shapes)
                .ok_or(RenderError::InvalidGraph)?;
            shapes_node(graph, plan, clip.source_time)
        }
        (Some(Generator::Effect { effect }), _) => generator_effect_node(
            renderer,
            graph,
            effect,
            clip.source_time,
            clip.data,
            runtime,
        ),
        (Some(Generator::Fill { paint }), _) => Ok(fill_node(graph, paint, runtime)),
        (None, Some(frame)) => frame.add_to(graph),
        (None, None) => Err(RenderError::InvalidGraph),
    }
}

fn shifted_clip_picture<'a>(
    renderer: &dyn EffectCatalog,
    graph: &mut RenderGraph<'a>,
    clip: &'a ActiveClip<'a>,
    source_time: MediaTime,
    frame: Option<&StepFrame<'a>>,
    runtime: EffectRuntime,
) -> Result<RenderNodeId, RenderError> {
    if clip.adjustment || clip.source_composition.is_some() {
        return Err(RenderError::InvalidGraph);
    }
    match (clip.generator, frame) {
        (Some(Generator::Text { .. }), Some(StepFrame::Text(text))) => text.add_to(graph),
        (Some(Generator::Layout { .. }), Some(StepFrame::Layout(layout))) => {
            layout.add_to(graph, &[])
        }
        (Some(Generator::Text { .. } | Generator::Layout { .. }), _) => {
            Err(RenderError::MissingText)
        }
        (Some(Generator::Shapes { .. }), _) => {
            let plan = clip
                .plan
                .and_then(GeneratorPlan::shapes)
                .ok_or(RenderError::InvalidGraph)?;
            shapes_node(graph, plan, source_time)
        }
        (Some(Generator::Effect { effect }), _) => {
            generator_effect_node(renderer, graph, effect, source_time, clip.data, runtime)
        }
        (Some(Generator::Fill { paint }), _) => Ok(fill_node(graph, paint, runtime)),
        (None, Some(StepFrame::Media(frame))) => frame.add_to(graph),
        (None, _) => Err(RenderError::InvalidGraph),
    }
}

/// A shapes generator's picture at picture time `time`, drawn as a vector scene at graph size.
fn shapes_node(
    graph: &mut RenderGraph<'_>,
    plan: &ShapesPlan,
    time: MediaTime,
) -> Result<RenderNodeId, RenderError> {
    let size = graph.size();
    let canvas = alpha2_geometry::CanvasSize::new(size.width, size.height);
    let scene = plan
        .scene(time, canvas, &|| graph.check_stop().is_err())
        .map_err(|alpha2_geometry::Stopped| RenderError::Stopped)?;
    Ok(graph.add_vector(scene))
}

fn scene_until(
    graph: &RenderGraph<'_>,
    items: &[alpha2_geometry::EvaluatedItem],
    canvas: alpha2_geometry::CanvasSize,
) -> Result<Arc<alpha2_geometry::VectorScene>, RenderError> {
    alpha2_geometry::build_scene_until(items, canvas, &|| graph.check_stop().is_err())
        .map(Arc::new)
        .map_err(|alpha2_geometry::Stopped| RenderError::Stopped)
}

/// A fill is timeless, so its node has the same cache key in every frame.
fn fill_node(
    graph: &mut RenderGraph<'_>,
    paint: &alpha2_model::Paint,
    runtime: EffectRuntime,
) -> RenderNodeId {
    graph.add_generator(
        EffectId::from_static(GENERATOR_EFFECT_ID, 1),
        crate::generated::fill_params(paint),
        timeless(runtime),
    )
}

fn generator_effect_node<'a>(
    renderer: &dyn EffectCatalog,
    graph: &mut RenderGraph<'a>,
    effect: &'a alpha2_model::ClipEffect,
    picture_time: MediaTime,
    context: SampleContext<'a>,
    runtime: EffectRuntime,
) -> Result<RenderNodeId, RenderError> {
    let id = project_effect_id(renderer, &effect.id, effect.version)?;
    let active = ActiveEffect::new(effect, picture_time, context);
    let params = effect_params(renderer, &id, active);
    let runtime = effect_runtime(
        renderer,
        &id,
        &params,
        EffectRuntime {
            time: picture_time,
            ..runtime
        },
    );
    Ok(graph.add_generator_with_resources(id, params, effect_resources(active), runtime))
}

#[derive(Clone, Copy)]
enum ClipStep<'c, 'a> {
    Unbound,
    Picture(&'a ActiveClip<'a>, &'c ClipFrames<'a>),
    Backdrop(RenderNodeId),
}

/// Draws a compiled composition's steps in order, each sampled at the composition time plus its
/// offset. Clip steps draw what `clip` says.
fn plan_node<'a>(
    renderer: &dyn EffectCatalog,
    graph: &mut RenderGraph<'a>,
    composition: ActiveComposition<'a>,
    media: &[Option<StepFrame<'a>>],
    clip: ClipStep<'_, 'a>,
    (runtime, motion): (EffectRuntime, shutter::FrameMotion),
) -> Result<RenderNodeId, RenderError> {
    let plan = composition.plan();
    let time = composition.time();
    let mut built: Vec<RenderNodeId> = Vec::with_capacity(plan.steps.len());
    let mut picture = None;
    let mut outside_the_clip = None;
    for (index, step) in plan.steps.iter().enumerate() {
        let at = plan.step_time(index, time);
        let step_runtime = EffectRuntime {
            time: at,
            ..runtime
        };
        let node = match &step.op {
            // Every clip step draws the same picture.
            StepOp::Clip => match (picture, clip) {
                (Some(node), _) | (None, ClipStep::Backdrop(node)) => node,
                (None, ClipStep::Picture(clip, textures)) => *picture.insert(clip_picture(
                    renderer,
                    graph,
                    clip,
                    textures,
                    (runtime, motion),
                )?),
                (None, ClipStep::Unbound) => return Err(RenderError::InvalidGraph),
            },
            StepOp::ShiftedClip { shift } => match (clip, composition.shifted_clip_time(*shift)) {
                (ClipStep::Picture(clip, _), Some(source_time)) => {
                    let frame = media.get(index).and_then(Option::as_ref);
                    shifted_clip_picture(renderer, graph, clip, source_time, frame, runtime)?
                }
                (ClipStep::Picture(..), None) => match outside_the_clip {
                    Some(node) => node,
                    None => *outside_the_clip.insert(
                        graph
                            .add_composite(Vec::new())
                            .map_err(GraphError::into_render_error)?,
                    ),
                },
                (ClipStep::Backdrop(_) | ClipStep::Unbound, _) => {
                    return Err(RenderError::InvalidGraph);
                }
            },
            StepOp::Media { .. } => match media.get(index).and_then(Option::as_ref) {
                Some(StepFrame::Media(frame)) => frame.add_to(graph)?,
                _ => return Err(RenderError::InvalidGraph),
            },
            StepOp::Generator { generator, .. }
                if matches!(**generator, Generator::Text { .. }) =>
            {
                match media.get(index).and_then(Option::as_ref) {
                    Some(StepFrame::Text(text)) => text.add_to(graph)?,
                    _ => return Err(RenderError::MissingText),
                }
            }
            StepOp::Generator {
                generator, inputs, ..
            } if matches!(**generator, Generator::Layout { .. }) => {
                match media.get(index).and_then(Option::as_ref) {
                    Some(StepFrame::Layout(layout)) => {
                        let inputs = inputs
                            .iter()
                            .map(|(name, step)| Ok((name.clone(), step_input(&built, *step)?)))
                            .collect::<Result<Vec<_>, RenderError>>()?;
                        layout.add_to(graph, &inputs)?
                    }
                    _ => return Err(RenderError::MissingText),
                }
            }
            StepOp::Transform {
                input,
                transform,
                motion_blur: true,
            } => {
                let aspect = graph_aspect(graph);
                let context = composition.step_data(index);
                motion
                    .placement(
                        sample_visual(transform, at, aspect, &context),
                        Some(shutter::Motion {
                            properties: transform,
                            time: at,
                            aspect,
                            context: &context,
                        }),
                    )
                    .node(graph, step_input(&built, *input)?)?
            }
            op => step_node(
                renderer,
                graph,
                op,
                &built,
                at,
                step_runtime,
                composition.step_data(index),
            )?,
        };
        built.push(node);
    }
    step_input(&built, plan.output)
}

// A node names at most as many inputs as an effect may declare.
const _: () = assert!(alpha2_model::MAX_EFFECT_INPUTS == alpha2_render::MAX_EFFECT_INPUTS);

fn step_input(built: &[RenderNodeId], step: usize) -> Result<RenderNodeId, RenderError> {
    built.get(step).copied().ok_or(RenderError::InvalidGraph)
}

#[allow(clippy::too_many_lines)]
fn step_node<'a>(
    renderer: &dyn EffectCatalog,
    graph: &mut RenderGraph<'a>,
    op: &'a StepOp,
    built: &[RenderNodeId],
    time: MediaTime,
    runtime: EffectRuntime,
    context: SampleContext<'a>,
) -> Result<RenderNodeId, RenderError> {
    let input = |step: usize| step_input(built, step);
    let node = match op {
        StepOp::Clip | StepOp::ShiftedClip { .. } | StepOp::Media { .. } => {
            return Err(RenderError::InvalidGraph);
        }
        StepOp::Generator {
            generator, plan, ..
        } => {
            let at = op
                .clock()
                .ok_or(RenderError::InvalidGraph)?
                .source_time(time);
            match &**generator {
                Generator::Text { .. } | Generator::Layout { .. } => {
                    return Err(RenderError::InvalidGraph);
                }
                Generator::Shapes { .. } => {
                    let plan = plan
                        .as_deref()
                        .and_then(GeneratorPlan::shapes)
                        .ok_or(RenderError::InvalidGraph)?;
                    shapes_node(graph, plan, at)?
                }
                Generator::Effect { effect } => {
                    generator_effect_node(renderer, graph, effect, at, context, runtime)?
                }
                Generator::Fill { paint } => fill_node(graph, paint, runtime),
            }
        }
        StepOp::Effect {
            input: from,
            inputs,
            effect,
        } => {
            let id = project_effect_id(renderer, &effect.id, effect.version)?;
            let active = ActiveEffect::new(effect, time, context);
            let params = effect_params(renderer, &id, active);
            let runtime = effect_runtime(renderer, &id, &params, runtime);
            let mut named = EffectInputs::new();
            for (name, step) in inputs {
                named.insert(name.as_str(), input(*step)?);
            }
            graph.add_effect_with_inputs(
                id,
                input(*from)?,
                named,
                params,
                effect_resources(active),
                runtime,
            )
        }
        .map_err(GraphError::into_render_error)?,
        StepOp::Transition {
            from,
            to,
            effect,
            progress,
        } => {
            let id = project_effect_id(renderer, &effect.id, effect.version)?;
            let active = ActiveEffect::new(effect, time, context);
            let params = effect_params(renderer, &id, active);
            let runtime = EffectRuntime {
                progress: sample_scalar(progress, time, &context).clamp(0.0, 1.0),
                ..effect_runtime(renderer, &id, &params, runtime)
            };
            graph.add_transition_with_resources(
                id,
                input(*from)?,
                input(*to)?,
                params,
                effect_resources(active),
                runtime,
            )
        }
        .map_err(GraphError::into_render_error)?,
        StepOp::Transform {
            input: from,
            transform,
            ..
        } => graph
            .add_composite(vec![GraphLayer {
                source: input(*from)?,
                visual: layer_transform(sample_visual(
                    transform,
                    time,
                    graph_aspect(graph),
                    &context,
                )),
                blend_mode: BlendMode::Normal,
            }])
            .map_err(GraphError::into_render_error)?,
        StepOp::Merge { layers } => {
            let layers = layers
                .iter()
                .map(|layer| {
                    let mut placed = identity_layer(input(layer.input)?);
                    placed.visual.opacity =
                        sample_scalar(&layer.opacity, time, &context).clamp(0.0, 1.0);
                    placed.blend_mode = blend_mode(layer.blend_mode);
                    Ok(placed)
                })
                .collect::<Result<Vec<_>, RenderError>>()?;
            graph
                .add_composite(layers)
                .map_err(GraphError::into_render_error)?
        }
        StepOp::Matte {
            input: from,
            matte,
            mode,
        } => matte_node(graph, input(*from)?, input(*matte)?, *mode, runtime)?,
        StepOp::ShapeMask { input: from, masks } => {
            mask_node(graph, input(*from)?, masks, time, runtime, &context)?
        }
        StepOp::KeyMix {
            backdrop,
            input: from,
            mask,
            opacity,
        } => key_mix_node(
            graph,
            input(*from)?,
            input(*backdrop)?,
            mask.map(input).transpose()?,
            sample_scalar(opacity, time, &context).clamp(0.0, 1.0),
            runtime,
        )?,
    };
    Ok(node)
}

fn key_mix_node(
    graph: &mut RenderGraph<'_>,
    picture: RenderNodeId,
    backdrop: RenderNodeId,
    mask: Option<RenderNodeId>,
    opacity: f32,
    runtime: EffectRuntime,
) -> Result<RenderNodeId, RenderError> {
    let mut inputs = EffectInputs::new();
    inputs.insert(KEY_MIX_BACKDROP, backdrop);
    let effect = match mask {
        Some(mask) => {
            inputs.insert(KEY_MIX_MASK, mask);
            KEY_MIX_EFFECT_ID
        }
        None => KEY_MIX_UNMASKED_EFFECT_ID,
    };
    graph
        .add_effect_with_inputs(
            EffectId::from_static(effect, 1),
            picture,
            inputs,
            EffectParams::new().with(KEY_MIX_OPACITY, ParamValue::Float(opacity)),
            EffectResources::new(),
            timeless(runtime),
        )
        .map_err(GraphError::into_render_error)
}

/// Graph width over height, for motion along spatial curves.
fn graph_aspect(graph: &RenderGraph<'_>) -> f64 {
    let size = graph.size();
    f64::from(size.width) / f64::from(size.height)
}

/// `source` kept inside `masks` at `time`. Each outline is drawn as opaque white; feathering is
/// a Gaussian with deviation `0.3125 * feather` (of the shorter side), giving a 10-90 percent
/// ramp `0.8 * feather` wide. One pass combines the masks in order.
fn mask_node(
    graph: &mut RenderGraph<'_>,
    source: RenderNodeId,
    masks: &[ShapeMask],
    time: MediaTime,
    runtime: EffectRuntime,
    context: &SampleContext<'_>,
) -> Result<RenderNodeId, RenderError> {
    let size = graph.size();
    let canvas = alpha2_geometry::CanvasSize::new(size.width, size.height);
    let aspect = graph_aspect(graph);
    let unit = size.width.min(size.height);
    let white = alpha2_model::Paint::Solid {
        color: alpha2_model::Rgba::new(1.0, 1.0, 1.0, 1.0),
    };
    let shown = &masks[..masks.len().min(MAX_SHAPE_MASKS)];
    if shown.is_empty() {
        return Ok(source);
    }
    let mut coverages = Vec::with_capacity(shown.len());
    for mask in shown {
        let outline = alpha2_eval::evaluate_geometry(&mask.shape, time, aspect, context);
        let items = [
            alpha2_geometry::EvaluatedItem::Geometry(outline),
            alpha2_geometry::EvaluatedItem::Fill {
                paint: white.clone(),
                opacity: 1.0,
                rule: mask.fill_rule,
            },
        ];
        let scene = scene_until(graph, &items, canvas)?;
        let coverage = graph.add_vector(scene);
        #[allow(clippy::cast_precision_loss)]
        let sigma = 0.3125 * sample_scalar(&mask.feather, time, context).max(0.0) * unit as f32;
        let coverage = graph
            .add_gaussian_pixels(coverage, sigma, timeless(runtime))
            .map_err(GraphError::into_render_error)?;
        if sigma > 0.0 {
            graph
                .set_cache_intent(coverage, CacheIntent::Auto)
                .map_err(GraphError::into_render_error)?;
        }
        coverages.push((coverage, mask.invert, mask.mode));
    }
    coverage_mask(graph, source, &coverages)
}

/// `source` kept by the alpha of up to [`MAX_SHAPE_MASKS`] `coverages`, combined in one pass.
pub(crate) fn coverage_mask(
    graph: &mut RenderGraph<'_>,
    source: RenderNodeId,
    coverages: &[(RenderNodeId, bool, MaskMode)],
) -> Result<RenderNodeId, RenderError> {
    if coverages.is_empty() || coverages.len() > MAX_SHAPE_MASKS {
        return Err(RenderError::InvalidGraph);
    }
    let size = graph.size();
    #[allow(clippy::cast_precision_loss)]
    let runtime = EffectRuntime {
        ratio: size.width as f32 / size.height as f32,
        ..EffectRuntime::default()
    };
    let mut inputs = EffectInputs::new();
    let mut params = EffectParams::with_capacity(coverages.len() * 2);
    for (&(coverage, invert, mode), names) in coverages.iter().zip(MASK_COMBINE_NAMES) {
        inputs.insert(names.input, coverage);
        params.insert(names.invert, ParamValue::Bool(invert));
        params.insert(
            names.mode,
            ParamValue::Enum(match mode {
                MaskMode::Add => 0,
                MaskMode::Subtract => 1,
                MaskMode::Intersect => 2,
            }),
        );
    }
    graph
        .add_effect_with_inputs(
            EffectId::from_static(MASK_COMBINE_EFFECT_IDS[coverages.len() - 1], 1),
            source,
            inputs,
            params,
            EffectResources::new(),
            runtime,
        )
        .map_err(GraphError::into_render_error)
}

const fn is_inverted(mode: MatteMode) -> bool {
    matches!(mode, MatteMode::AlphaInverted | MatteMode::LumaInverted)
}

/// `layer` kept by `matte`. Both are drawn onto the canvas first, so the matte applies where
/// they land regardless of transforms.
fn matted_layer(
    graph: &mut RenderGraph<'_>,
    layer: GraphLayer,
    coverage: RenderNodeId,
    mode: MatteMode,
    runtime: EffectRuntime,
) -> Result<GraphLayer, RenderError> {
    let picture = alone(graph, layer)?;
    let matted = matte_node(graph, picture, coverage, mode, runtime)?;
    Ok(GraphLayer {
        blend_mode: layer.blend_mode,
        ..identity_layer(matted)
    })
}

fn alone(graph: &mut RenderGraph<'_>, layer: GraphLayer) -> Result<RenderNodeId, RenderError> {
    graph
        .add_composite(vec![GraphLayer {
            blend_mode: BlendMode::Normal,
            ..layer
        }])
        .map_err(GraphError::into_render_error)
}

fn effect_runtime(
    renderer: &dyn EffectCatalog,
    effect: &EffectId,
    params: &EffectParams<'_>,
    runtime: EffectRuntime,
) -> EffectRuntime {
    if renderer.effect_moves(effect, params) {
        runtime
    } else {
        EffectRuntime {
            time: MediaTime::ZERO,
            ..runtime
        }
    }
}

/// `runtime` without the frame time, for timeless engine passes so their cache key holds.
fn timeless(runtime: EffectRuntime) -> EffectRuntime {
    EffectRuntime {
        ratio: runtime.ratio,
        ..EffectRuntime::default()
    }
}

fn matte_node(
    graph: &mut RenderGraph<'_>,
    picture: RenderNodeId,
    coverage: RenderNodeId,
    mode: MatteMode,
    runtime: EffectRuntime,
) -> Result<RenderNodeId, RenderError> {
    graph
        .add_transition_with_resources(
            EffectId::from_static(TRACK_MATTE_EFFECT_ID, 1),
            picture,
            coverage,
            EffectParams::new()
                .with(
                    "luma",
                    ParamValue::Bool(matches!(mode, MatteMode::Luma | MatteMode::LumaInverted)),
                )
                .with("inverted", ParamValue::Bool(is_inverted(mode))),
            EffectResources::new(),
            // The matte ignores progress and time; an interior progress runs its body.
            EffectRuntime {
                progress: 0.5,
                ..timeless(runtime)
            },
        )
        .map_err(GraphError::into_render_error)
}

#[derive(Copy, Clone)]
enum FrameInputKind<'a> {
    Layer(GraphLayer),
    Adjustment {
        available: usize,
    },
    Transition {
        from: usize,
        to: usize,
        transition: &'a ActiveTransition<'a>,
    },
}

struct Backdrop<'l> {
    layers: &'l [GraphLayer],
    background: Option<Color>,
}

impl Backdrop<'_> {
    fn with(
        &self,
        graph: &mut RenderGraph<'_>,
        layer: Option<GraphLayer>,
    ) -> Result<RenderNodeId, RenderError> {
        let mut layers = Vec::with_capacity(self.layers.len() + 1);
        layers.extend_from_slice(self.layers);
        layers.extend(layer);
        match self.background {
            Some(background) => graph.add_composite_over(layers, background),
            None => graph.add_composite(layers),
        }
        .map_err(GraphError::into_render_error)
    }
}

fn compile_frame_input<'a>(
    graph: &mut RenderGraph<'a>,
    inputs: &[FrameInput<'a>],
    index: usize,
    backdrop: &Backdrop<'_>,
    (available, time, runtime, motion): (
        &[(&'a ActiveClip<'a>, ClipFrames<'a>)],
        MediaTime,
        EffectRuntime,
        shutter::FrameMotion,
    ),
    renderer: &dyn EffectCatalog,
) -> Result<RenderNodeId, RenderError> {
    if index >= inputs.len() {
        return Err(RenderError::InvalidGraph);
    }
    let mut compiled = vec![None; inputs.len()];
    let mut beneath = None;
    let mut pending = vec![(index, false)];
    while let Some((current, expanded)) = pending.pop() {
        if compiled[current].is_some() {
            continue;
        }
        match inputs[current].kind {
            FrameInputKind::Layer(layer) => {
                compiled[current] = Some(backdrop.with(graph, Some(layer))?);
            }
            FrameInputKind::Adjustment {
                available: position,
            } => {
                let (clip, textures) = available.get(position).ok_or(RenderError::InvalidGraph)?;
                let scene = match beneath {
                    Some(scene) => scene,
                    None => *beneath.insert(backdrop.with(graph, None)?),
                };
                compiled[current] = Some(if changes_nothing(clip, time, motion) {
                    scene
                } else {
                    adjusted_scene(
                        renderer,
                        graph,
                        (clip, textures),
                        scene,
                        (time, runtime, motion),
                    )?
                });
            }
            FrameInputKind::Transition {
                from,
                to,
                transition,
            } => {
                if from >= inputs.len() || to >= inputs.len() {
                    return Err(RenderError::InvalidGraph);
                }
                if !expanded {
                    pending.push((current, true));
                    if compiled[to].is_none() {
                        pending.push((to, false));
                    }
                    if compiled[from].is_none() {
                        pending.push((from, false));
                    }
                    continue;
                }
                let from = compiled[from].ok_or(RenderError::InvalidGraph)?;
                let to = compiled[to].ok_or(RenderError::InvalidGraph)?;
                let id = project_effect_id(
                    renderer,
                    transition.effect.id(),
                    transition.effect.version(),
                )?;
                let params = effect_params(renderer, &id, transition.effect);
                let runtime = EffectRuntime {
                    progress: transition.progress,
                    ..effect_runtime(renderer, &id, &params, runtime)
                };
                compiled[current] = Some(
                    graph
                        .add_transition_with_resources(
                            id,
                            from,
                            to,
                            params,
                            effect_resources(transition.effect),
                            runtime,
                        )
                        .map_err(GraphError::into_render_error)?,
                );
            }
        }
    }
    compiled[index].ok_or(RenderError::InvalidGraph)
}

fn identity_layer(source: RenderNodeId) -> GraphLayer {
    GraphLayer {
        source,
        visual: LayerTransform {
            position: [0.5, 0.5],
            anchor: [0.5, 0.5],
            scale: [1.0, 1.0],
            rotation_degrees: 0.0,
            opacity: 1.0,
        },
        blend_mode: BlendMode::Normal,
    }
}

/// A correction as a layer transform: turned and scaled about the layer's centre, then moved by
/// its translation in fractions of the displayed picture, as `Correction::apply` maps points.
fn correction_transform(correction: alpha2_eval::Correction) -> LayerTransform {
    LayerTransform {
        position: [
            0.5 + correction.translate.x * correction.picture.x,
            0.5 + correction.translate.y * correction.picture.y,
        ],
        anchor: [0.5, 0.5],
        scale: [correction.scale, correction.scale],
        rotation_degrees: correction.rotation_degrees,
        opacity: 1.0,
    }
}

pub(crate) const fn layer_transform(visual: EvaluatedVisual) -> LayerTransform {
    LayerTransform {
        position: [visual.position.x, visual.position.y],
        anchor: [visual.anchor.x, visual.anchor.y],
        scale: [visual.scale.x, visual.scale.y],
        rotation_degrees: visual.rotation_degrees,
        opacity: visual.opacity,
    }
}

/// The invocation's parameters at the frame's time.
///
/// Interpolated values are clamped to the parameter range since overshoot is intended motion.
/// Authored values pass as written, and the renderer rejects out-of-range ones.
fn effect_params<'a>(
    renderer: &dyn EffectCatalog,
    id: &EffectId,
    effect: ActiveEffect<'a>,
) -> EffectParams<'a> {
    let mut params = EffectParams::with_capacity(effect.authored().params.len());
    let definition = renderer.effect_definition(id);
    for (name, sample) in effect.params() {
        let mut value = param_value(sample.value);
        let spec = definition
            .as_ref()
            .and_then(|definition| definition.params.iter().find(|spec| spec.name == name));
        if let Some(spec) = spec {
            // A scalar data set feeding a Vec2 parameter sets both components.
            if let (ParamType::Vec2, ParamValue::Float(scalar)) = (spec.param_type, &value) {
                value = ParamValue::Vec2([*scalar, *scalar]);
            }
            if sample.interpolated {
                value = clamp_to_range(spec, value);
            }
        }
        params.insert(name, value);
    }
    params
}

fn project_effect_id(
    renderer: &dyn EffectCatalog,
    id: &str,
    version: u32,
) -> Result<EffectId, RenderError> {
    renderer
        .project_effect_id(id, version)
        .ok_or(RenderError::UnknownEffect)
}

fn clamp_to_range(spec: &ParamSpec, value: ParamValue) -> ParamValue {
    let clamp = |value: f32| {
        let value = spec.min.map_or(value, |minimum| value.max(minimum));
        spec.max.map_or(value, |maximum| value.min(maximum))
    };
    match value {
        ParamValue::Float(value) => ParamValue::Float(clamp(value)),
        ParamValue::Vec2([x, y]) => ParamValue::Vec2([clamp(x), clamp(y)]),
        ParamValue::Vec4(values) => ParamValue::Vec4(values.map(clamp)),
        other => other,
    }
}

fn effect_resources(effect: ActiveEffect<'_>) -> EffectResources {
    effect
        .resources()
        .fold(EffectResources::new(), |resources, (name, id)| {
            resources.with(name, id.as_str())
        })
}

const fn param_value(value: EffectValue) -> ParamValue {
    match value {
        EffectValue::Float(value) => ParamValue::Float(value),
        EffectValue::Vec2(value) => ParamValue::Vec2(value),
        EffectValue::Vec4(value) => ParamValue::Vec4(value),
        EffectValue::Color(value) => ParamValue::Color(value),
        EffectValue::Enum(value) => ParamValue::Enum(value),
        EffectValue::Bool(value) => ParamValue::Bool(value),
    }
}

pub(crate) const fn blend_mode(mode: ClipBlendMode) -> BlendMode {
    match mode {
        ClipBlendMode::Normal => BlendMode::Normal,
        ClipBlendMode::Multiply => BlendMode::Multiply,
        ClipBlendMode::Screen => BlendMode::Screen,
        ClipBlendMode::Overlay => BlendMode::Overlay,
        ClipBlendMode::Darken => BlendMode::Darken,
        ClipBlendMode::Lighten => BlendMode::Lighten,
        ClipBlendMode::ColorDodge => BlendMode::ColorDodge,
        ClipBlendMode::ColorBurn => BlendMode::ColorBurn,
        ClipBlendMode::HardLight => BlendMode::HardLight,
        ClipBlendMode::SoftLight => BlendMode::SoftLight,
        ClipBlendMode::Difference => BlendMode::Difference,
        ClipBlendMode::Exclusion => BlendMode::Exclusion,
        ClipBlendMode::Hue => BlendMode::Hue,
        ClipBlendMode::Saturation => BlendMode::Saturation,
        ClipBlendMode::Color => BlendMode::Color,
        ClipBlendMode::Luminosity => BlendMode::Luminosity,
        ClipBlendMode::PlusLighter => BlendMode::PlusLighter,
    }
}

mod shutter;
#[cfg(test)]
mod tests;
