use crate::hdr::HdrToneMap;
use crate::{
    Color, ColorDiagnostic, ColorPolicy, RenderError, RenderSize, RenderedTexture, Renderer,
    pipeline::{CachedSampledPipeline, CachedYuvPipeline},
};
use alpha2_media::{
    ChromaLocation, ColorMatrix, ColorMetadata, ColorPrimaries, ColorRange, Orientation, Rect,
    TransferFunction, YuvFormat,
};
use alpha2_shaders::{RGBA_PRESENT_WGSL, YUV_TO_LINEAR_WGSL, YUV16_TO_LINEAR_WGSL};
use std::fmt::Debug;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::pool::UploadTexture;
use crate::uniform::UniformArenaLease;

/// A rendered source texture plus presentation work its first consumer's encoder runs.
#[derive(Debug)]
pub struct PreparedSourceTexture {
    texture: RenderedTexture,
    pending: Option<PendingSourceWork>,
}

impl PreparedSourceTexture {
    /// Separates the sampleable output from its one-shot presentation work.
    #[must_use]
    pub fn into_parts(self) -> (RenderedTexture, Option<PendingSourceWork>) {
        (self.texture, self.pending)
    }

    /// GPU texture bytes held until presentation.
    #[must_use]
    pub fn retained_bytes(&self) -> u64 {
        texture_bytes(self.texture.size, self.texture.format).saturating_add(
            self.pending
                .as_ref()
                .map_or(0, PendingSourceWork::retained_bytes),
        )
    }
}

/// One source-presentation pass waiting to be encoded by its first consumer.
#[derive(Debug)]
pub struct PendingSourceWork {
    state: Mutex<Option<SourceWork>>,
    retained_bytes: u64,
    submitted: AtomicBool,
}

#[derive(Debug)]
pub(crate) struct SourceWork {
    pub(crate) label: &'static str,
    /// Whether the pass converts color into the working space (a plane repack does not).
    pub(crate) conversion: bool,
    pub(crate) pipeline: wgpu::RenderPipeline,
    pub(crate) layout: wgpu::BindGroupLayout,
    pub(crate) textures: arrayvec::ArrayVec<(u32, wgpu::TextureView), SOURCE_TEXTURES>,
    pub(crate) uniform_binding: u32,
    pub(crate) uniform: Vec<u8>,
    pub(crate) sampler: Option<wgpu::BindGroup>,
    pub(crate) output_view: wgpu::TextureView,
    pub(crate) output_size: RenderSize,
    pub(crate) work: crate::FrameCost,
    pub(crate) uploads: Vec<UploadTexture>,
    pub(crate) external_leases: Vec<Arc<dyn ExternalTextureLease>>,
}

pub(crate) const SOURCE_TEXTURES: usize = 4;

/// Keeps the decoder away from acquired surfaces until the submission that samples them is made.
/// Dropped on the thread that acquired them.
#[derive(Default)]
#[must_use]
pub struct SubmissionHold(Option<Box<dyn std::any::Any>>);

impl SubmissionHold {
    /// Holds `guard` until the submission.
    pub fn of(guard: impl std::any::Any) -> Self {
        Self(Some(Box::new(guard)))
    }
}

impl Debug for SubmissionHold {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("SubmissionHold")
            .field(&self.0.is_some())
            .finish()
    }
}

/// Keeps an imported native texture and its decoder surface alive until the submission that
/// samples it completes.
pub trait ExternalTextureLease: Debug + Send + Sync + 'static {
    /// Approximate native allocation bytes retained by this lease.
    fn retained_bytes(&self) -> u64;

    /// Stages native waits or signals on the renderer's next queue submission.
    fn prepare_submission(&self) -> bool {
        true
    }

    /// Flushes native work staged by `prepare_submission`. The renderer keeps the hold until it has
    /// submitted the frame.
    ///
    /// # Errors
    /// The frame's error, normally [`RenderError::ExternalTextureSync`].
    fn flush_submission(&self) -> Result<SubmissionHold, RenderError> {
        Ok(SubmissionHold::default())
    }

    /// Gives the resource back on the renderer's next queue submission, the last that uses it.
    ///
    /// Called in that submission's hold of the queue lock, under the holds of
    /// [`Self::flush_submission`].
    fn release_with_next_submission(&self) {}

    /// The driver did not take that submission, so nothing gives the resource back. Called in the
    /// same hold of the queue lock.
    fn submission_refused(&self) {}

    /// Called right after the command buffer using the resource is submitted.
    fn submitted(&self) {}

    /// Native signals already staged on the renderer's queue.
    ///
    /// Staging is cleared when its submission completes, so a nonzero count when the next frame
    /// stages means a leaked signal. Read only by a debug assertion.
    fn staged_signals(&self) -> usize {
        0
    }
}

/// Native leases whose submission has completed, waiting to be dropped outside `wgpu`'s
/// submit (see [`Renderer::submit`]).
#[derive(Debug, Default)]
pub(crate) struct RetiredLeases {
    state: Mutex<LeaseState>,
    /// Notified by each completion that parks leases, on whatever thread runs it.
    pub(crate) parks: crate::settle::CallbackSignal,
    /// Test-only: delay before parking, from another thread, simulating a foreign poll.
    #[cfg(test)]
    pub(crate) park_elsewhere_after: Mutex<Option<std::time::Duration>>,
}

#[derive(Debug, Default)]
struct LeaseState {
    parked: Vec<Arc<dyn ExternalTextureLease>>,
    awaited: std::collections::BTreeSet<u64>,
    next: u64,
}

impl RetiredLeases {
    fn lock(&self) -> std::sync::MutexGuard<'_, LeaseState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn await_completion(&self) -> u64 {
        let mut state = self.lock();
        let ticket = state.next;
        state.next += 1;
        state.awaited.insert(ticket);
        ticket
    }

    fn park(&self, ticket: u64, leases: Vec<Arc<dyn ExternalTextureLease>>) {
        {
            let mut state = self.lock();
            state.parked.extend(leases);
            state.awaited.remove(&ticket);
        }
        self.parks.notify();
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn next(&self) -> u64 {
        self.lock().next
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn awaited_before(&self, ticket: u64) -> bool {
        self.lock()
            .awaited
            .first()
            .is_some_and(|oldest| *oldest < ticket)
    }

    /// Drops every parked lease and returns the count. Never call inside a queue submission.
    pub(crate) fn drain(&self) -> usize {
        let leases = std::mem::take(&mut self.lock().parked);
        let released = leases.len();
        drop(leases);
        released
    }
}

#[derive(Debug, Default)]
#[must_use]
pub(crate) struct SourceHolds {
    pub(crate) holds: Vec<SubmissionHold>,
    pub(crate) leases: Vec<Arc<dyn ExternalTextureLease>>,
}

pub(crate) struct SourceWorkTicket<'a> {
    owner: &'a PendingSourceWork,
    work: Option<SourceWork>,
}

impl PendingSourceWork {
    pub(crate) fn new(work: SourceWork) -> Self {
        let retained_bytes = work
            .uploads
            .iter()
            .fold(0_u64, |total, input| {
                total.saturating_add(input.retained_bytes())
            })
            .saturating_add(work.external_leases.iter().fold(0_u64, |total, lease| {
                total.saturating_add(lease.retained_bytes())
            }));
        Self {
            state: Mutex::new(Some(work)),
            retained_bytes,
            submitted: AtomicBool::new(false),
        }
    }

    /// Bytes held only until the pending pass is submitted.
    #[must_use]
    pub fn retained_bytes(&self) -> u64 {
        if self.submitted.load(Ordering::Acquire) {
            0
        } else {
            self.retained_bytes
        }
    }

    /// Takes the work unless a frame already has; call only under the frame lock (see
    /// [`crate::graph_submit::begin_source_work`]).
    pub(crate) fn begin(
        &self,
        _frame: &crate::renderer::FrameGuard,
    ) -> Option<SourceWorkTicket<'_>> {
        let work = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()?;
        Some(SourceWorkTicket {
            owner: self,
            work: Some(work),
        })
    }
}

impl SourceWorkTicket<'_> {
    pub(crate) fn uniform_bytes(&self) -> u64 {
        let work = self.work.as_ref().expect("live source work ticket");
        u64::try_from(work.uniform.len()).unwrap_or(u64::MAX)
    }

    pub(crate) fn output_size(&self) -> RenderSize {
        self.work
            .as_ref()
            .expect("live source work ticket")
            .output_size
    }

    pub(crate) fn work(&self) -> crate::FrameCost {
        self.work.as_ref().expect("live source work ticket").work
    }

    pub(crate) fn encode(
        &self,
        renderer: &Renderer,
        encoder: &mut impl crate::renderer::PassEncoder,
        uniforms: &mut UniformArenaLease,
    ) -> Result<(), RenderError> {
        let work = self.work.as_ref().expect("live source work ticket");
        let uniform = uniforms.write(&work.uniform)?;
        let mut entries = arrayvec::ArrayVec::<_, { SOURCE_TEXTURES + 1 }>::new();
        entries.extend(
            work.textures
                .iter()
                .map(|(binding, view)| wgpu::BindGroupEntry {
                    binding: *binding,
                    resource: wgpu::BindingResource::TextureView(view),
                }),
        );
        entries.push(wgpu::BindGroupEntry {
            binding: work.uniform_binding,
            resource: uniforms.dynamic_binding(uniform.size()),
        });
        let bind_group = renderer.bind_group(&wgpu::BindGroupDescriptor {
            label: Some(work.label),
            layout: &work.layout,
            entries: &entries,
        });
        let offset = uniform.dynamic_offset();
        encoder.placed_pass(
            work.work,
            crate::composite::PixelRect::whole(work.output_size),
            crate::submission_pilot::PassKind::Conversion.key(work.output_size.pixels()),
            |encoder, crate::submission_planner::Piece { scissor, first }| {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(work.label),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &work.output_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: if first {
                                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                if let Some(scissor) = scissor {
                    if scissor.area() == 0 {
                        return;
                    }
                    pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
                }
                pass.set_pipeline(&work.pipeline);
                pass.set_bind_group(0, &bind_group, &[offset]);
                if let Some(sampler) = &work.sampler {
                    pass.set_bind_group(crate::bind_group::SAMPLER_GROUP, sampler, &[]);
                }
                pass.draw(0..3, 0..1);
            },
        );
        Ok(())
    }

    pub(crate) fn has_no_staged_signals(&self) -> bool {
        self.work.as_ref().is_none_or(|work| {
            work.external_leases
                .iter()
                .all(|lease| lease.staged_signals() == 0)
        })
    }

    pub(crate) fn prepare_submission(&self) -> bool {
        let work = self.work.as_ref().expect("live source work ticket");
        work.external_leases
            .iter()
            .all(|lease| lease.prepare_submission())
    }

    pub(crate) fn flush_submission(&self, held: &mut SourceHolds) -> Result<(), RenderError> {
        let work = self.work.as_ref().expect("live source work ticket");
        for lease in &work.external_leases {
            held.holds.push(lease.flush_submission()?);
            held.leases.push(Arc::clone(lease));
        }
        Ok(())
    }

    pub(crate) fn complete(mut self, renderer: &Renderer, standalone_submission: bool) {
        let work = self.work.take().expect("live source work ticket");
        let work_conversion = work.conversion;
        drop(work.uploads);
        if !work.external_leases.is_empty() {
            let leases = work.external_leases;
            for lease in &leases {
                lease.submitted();
            }
            // Runs inside `wgpu`'s submit: only park here, since dropping inverts `FFmpeg`'s lock
            // order.
            let retired = Arc::clone(&renderer.retired_leases);
            let ticket = retired.await_completion();
            #[cfg(test)]
            let elsewhere = *retired
                .park_elsewhere_after
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            renderer.gpu.on_submitted_work_done(move || {
                #[cfg(test)]
                if let Some(delay) = elsewhere {
                    std::thread::spawn(move || {
                        std::thread::sleep(delay);
                        retired.park(ticket, leases);
                    });
                    return;
                }
                retired.park(ticket, leases);
            });
        }
        self.owner.submitted.store(true, Ordering::Release);
        crate::diagnostics::record_source_work(
            &renderer.diagnostics,
            1,
            standalone_submission,
            work_conversion,
        );
    }
}

impl Drop for SourceWorkTicket<'_> {
    fn drop(&mut self) {
        let Some(work) = self.work.take() else {
            return;
        };
        let mut state = self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        debug_assert!(state.is_none());
        *state = Some(work);
    }
}

/// How an RGBA source texture stores color relative to its alpha.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SourceAlpha {
    /// Color independent of alpha, as decoders deliver it. Presentation premultiplies it.
    Straight,
    /// Color already multiplied by alpha, as a browser 2D canvas stores it.
    Premultiplied,
}

/// How the RGBA presentation pass reads its source texture.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum PresentedEncoding {
    /// sRGB-encoded color, straight or premultiplied.
    Srgb(SourceAlpha),
    /// Premultiplied linear BT.709 color, encoded with the sRGB curve extended beyond `[0, 1]`.
    Linear,
}

/// GPU presentation transform applied while converting a decoded source.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SourcePresentation {
    /// Size of the stored picture: the canvas, or [`Self::reduced`].
    pub output_size: RenderSize,
    /// The canvas the source is contained in. Pixels outside the source are transparent.
    pub canvas: RenderSize,
    /// Visible crop inside the coded source.
    pub visible_rect: Rect,
    /// How the source is shown upright: mirrored, then rotated.
    pub orientation: Orientation,
    /// Horizontal pixel aspect-ratio numerator and denominator.
    pub sample_aspect_ratio: (u32, u32),
    /// Chroma sample position. An unspecified location is sampled as centered.
    pub chroma_siting: ChromaLocation,
}

impl SourcePresentation {
    /// Creates an unrotated, square-pixel full-frame presentation.
    #[must_use]
    pub const fn identity(size: RenderSize) -> Self {
        Self {
            output_size: size,
            canvas: size,
            visible_rect: Rect {
                x: 0,
                y: 0,
                width: size.width,
                height: size.height,
            },
            orientation: Orientation::UPRIGHT,
            sample_aspect_ratio: (1, 1),
            chroma_siting: ChromaLocation::Unspecified,
        }
    }

    /// The same picture stored `reduction` times smaller than the canvas per axis, or the
    /// nearest power of two below that gives each stored pixel at most 8 source pixels per axis,
    /// which is what the fitting pass averages. Every normalized place on the canvas is kept.
    #[must_use]
    pub fn reduced(self, reduction: u32) -> Self {
        let mut reduction = reduction.max(1);
        loop {
            let reduced = Self {
                output_size: RenderSize {
                    width: self.canvas.width.div_ceil(reduction),
                    height: self.canvas.height.div_ceil(reduction),
                },
                ..self
            };
            let (across, down) = displayed_extent(reduced);
            let [_, _, width, height] = draw_rect(reduced);
            let averaged = f64::from(across) <= MAX_FILTER_TAPS * width
                && f64::from(down) <= MAX_FILTER_TAPS * height;
            if averaged || reduction == 1 {
                return reduced;
            }
            reduction /= 2;
        }
    }
}

/// The canvas a source is contained in, and how many times smaller than it, per axis, the picture
/// is stored ([`SourcePresentation::reduced`]).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SourceFit {
    /// The canvas.
    pub canvas: RenderSize,
    /// 1, 2, 4, 8 or 16.
    pub reduction: u32,
}

impl From<RenderSize> for SourceFit {
    fn from(canvas: RenderSize) -> Self {
        Self {
            canvas,
            reduction: 1,
        }
    }
}

impl SourceFit {
    /// `shown` contained in this canvas and stored at this reduction.
    #[must_use]
    pub fn stored(self, shown: SourcePresentation) -> SourcePresentation {
        SourcePresentation {
            canvas: self.canvas,
            ..shown
        }
        .reduced(self.reduction)
    }
}

const MAX_FILTER_TAPS: f64 = 8.0;

/// Borrowed 8-bit planar 4:2:0 source.
#[derive(Copy, Clone, Debug)]
pub struct Yuv420Frame<'a> {
    /// Luma bytes including row padding.
    pub y: &'a [u8],
    /// Blue-difference chroma bytes including row padding.
    pub u: &'a [u8],
    /// Red-difference chroma bytes including row padding.
    pub v: &'a [u8],
    /// Luma row stride.
    pub y_stride: u32,
    /// Chroma row stride shared by U and V.
    pub chroma_stride: u32,
    /// Coded dimensions.
    pub size: RenderSize,
    /// Straight source alpha.
    pub alpha: f32,
    /// Optional stream color metadata.
    pub color: Option<ColorMetadata>,
}

impl<'a> From<Yuv420Frame<'a>> for YuvFrame<'a> {
    fn from(frame: Yuv420Frame<'a>) -> Self {
        Self {
            format: YuvFormat::I420,
            planes: [
                SourcePlane {
                    bytes: frame.y,
                    stride: frame.y_stride,
                },
                SourcePlane {
                    bytes: frame.u,
                    stride: frame.chroma_stride,
                },
                SourcePlane {
                    bytes: frame.v,
                    stride: frame.chroma_stride,
                },
            ],
            alpha_plane: None,
            size: frame.size,
            alpha: frame.alpha,
            color: frame.color,
        }
    }
}

/// One borrowed source plane: rows `stride` bytes apart.
#[derive(Copy, Clone, Debug)]
pub struct SourcePlane<'a> {
    /// Plane bytes including row padding.
    pub bytes: &'a [u8],
    /// Bytes between adjacent rows.
    pub stride: u32,
}

/// Borrowed planar or semi-planar YCbCr source of any subsampling and depth
/// [`YuvFormat::is_supported`] accepts.
#[derive(Copy, Clone, Debug)]
pub struct YuvFrame<'a> {
    /// How the planes store their samples.
    pub format: YuvFormat,
    /// Luma, U and V; or luma and interleaved chroma, with the third plane ignored.
    pub planes: [SourcePlane<'a>; 3],
    /// Straight full-range alpha at luma size and depth, present exactly when
    /// [`YuvFormat::alpha`] is set.
    pub alpha_plane: Option<SourcePlane<'a>>,
    /// Coded dimensions.
    pub size: RenderSize,
    /// Straight source alpha.
    pub alpha: f32,
    /// Optional stream color metadata.
    pub color: Option<ColorMetadata>,
}

/// How an uploaded plane stores samples on the GPU.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum PlaneStorage {
    /// 8-bit samples as `R8Unorm`/`Rg8Unorm`.
    Unorm8,
    /// 16-bit containers as `R16Unorm`/`Rg16Unorm`.
    Unorm16,
    /// 16-bit containers as `R16Uint`/`Rg16Uint`, for devices without 16-bit normalized textures
    /// (browser `WebGPU`). The conversion normalizes them on the GPU.
    Uint16,
}

impl PlaneStorage {
    fn texture_format(self, interleaved: bool) -> wgpu::TextureFormat {
        match (self, interleaved) {
            (Self::Unorm8, false) => wgpu::TextureFormat::R8Unorm,
            (Self::Unorm8, true) => wgpu::TextureFormat::Rg8Unorm,
            (Self::Unorm16, false) => wgpu::TextureFormat::R16Unorm,
            (Self::Unorm16, true) => wgpu::TextureFormat::Rg16Unorm,
            (Self::Uint16, false) => wgpu::TextureFormat::R16Uint,
            (Self::Uint16, true) => wgpu::TextureFormat::Rg16Uint,
        }
    }

    /// Factor that turns a sampled value into `code / (2^depth - 1)`.
    ///
    /// A `u16` container samples as `container / 65535`, so a low-aligned 10-bit code peaks at
    /// `1023 / 65535` and a high-aligned `P010` code at `65472 / 65535`.
    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn code_scale(self, format: YuvFormat) -> f32 {
        match self {
            Self::Unorm8 => 1.0,
            Self::Unorm16 | Self::Uint16 => {
                let maximum = ((1_u32 << format.bit_depth) - 1) as f32;
                let alignment = if format.msb_aligned {
                    (1_u32 << (16 - u32::from(format.bit_depth))) as f32
                } else {
                    1.0
                };
                65535.0 / (maximum * alignment)
            }
        }
    }
}

/// A straight alpha plane in CPU memory beside [`GpuVideoPlanes`], at the luma's depth and
/// alignment: `size` samples from the planes' top left. It covers at least the visible rect and
/// may stop short of the coded size past it.
#[derive(Copy, Clone, Debug)]
#[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
pub struct CpuAlphaPlane<'a> {
    /// The samples, rows `stride` bytes apart.
    pub plane: SourcePlane<'a>,
    /// Columns and rows of samples.
    pub size: RenderSize,
}

/// Borrowed views of a decoded YCbCr frame already resident on the GPU.
#[derive(Copy, Clone, Debug)]
#[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
pub struct GpuVideoPlanes<'a> {
    /// Luma view.
    pub y: &'a wgpu::TextureView,
    /// U view, or the interleaved UV view.
    pub chroma: &'a wgpu::TextureView,
    /// V view; absent when chroma is interleaved.
    pub v: Option<&'a wgpu::TextureView>,
    /// `R8`/`RG8` for 8-bit, `R16`/`RG16` normalized above.
    pub format: YuvFormat,
    /// Coded dimensions.
    pub size: RenderSize,
    /// Straight source alpha.
    pub alpha: f32,
    /// Optional stream color metadata.
    pub color: Option<ColorMetadata>,
}

impl Renderer {
    /// Prepares an uploaded RGBA texture for presentation by its first consumer, without
    /// submitting.
    ///
    /// # Errors
    /// Returns an image-data error for invalid presentation metadata.
    pub fn prepare_rgba_presented(
        &self,
        source: UploadTexture,
        source_size: RenderSize,
        presentation: SourcePresentation,
        alpha: SourceAlpha,
    ) -> Result<PreparedSourceTexture, RenderError> {
        let view = source.view().clone();
        let prepared = self.prepare_rgba_presented_inner(
            &view,
            source_size,
            presentation,
            PresentedEncoding::Srgb(alpha),
            vec![source],
        )?;
        Ok(prepared)
    }

    /// Prepares premultiplied linear BT.709 RGBA ([`Self::upload_linear_rgba16f`]) like
    /// [`Self::prepare_rgba_presented`].
    ///
    /// Filtered in linear light, then stored sRGB-encoded and premultiplied with the curve extended
    /// beyond `[0, 1]` as far as the intermediate holds. Color under zero alpha is dropped.
    ///
    /// # Errors
    /// Returns an image-data error for invalid presentation metadata.
    pub fn prepare_linear_presented(
        &self,
        source: UploadTexture,
        source_size: RenderSize,
        presentation: SourcePresentation,
    ) -> Result<PreparedSourceTexture, RenderError> {
        let view = source.view().clone();
        self.prepare_rgba_presented_inner(
            &view,
            source_size,
            presentation,
            PresentedEncoding::Linear,
            vec![source],
        )
    }

    /// Uploads an sRGB-encoded RGBA8 plane and prepares it like [`Self::prepare_rgba_presented`].
    ///
    /// # Errors
    /// Returns an image-data error for a short plane or invalid presentation metadata.
    pub fn prepare_rgba8_presented(
        &self,
        pixels: SourcePlane<'_>,
        size: RenderSize,
        presentation: SourcePresentation,
        alpha: SourceAlpha,
    ) -> Result<PreparedSourceTexture, RenderError> {
        let texture = self.write_rgba8(size, pixels)?;
        self.prepare_rgba_presented(texture, size, presentation, alpha)
    }

    pub(crate) fn prepare_rgba_presented_inner(
        &self,
        source_view: &wgpu::TextureView,
        source_size: RenderSize,
        presentation: SourcePresentation,
        encoding: PresentedEncoding,
        inputs: Vec<UploadTexture>,
    ) -> Result<PreparedSourceTexture, RenderError> {
        self.validate_size(source_size)?;
        self.validate_size(presentation.output_size)?;
        validate_presentation(source_size, presentation)?;
        let output_format = self.intermediate_format();
        let output = self.textures.acquire(
            self.gpu.device(),
            presentation.output_size,
            output_format,
            "alpha2 RGBA presentation target",
        );
        let cached = self.rgba_presentation_pipeline()?;
        let uniform_bytes = presentation_uniform_bytes(
            source_size,
            presentation,
            encoding,
            self.presentation_filter_samples(),
        );
        let output_view = output.view().clone();
        Ok(PreparedSourceTexture {
            texture: RenderedTexture::pooled(presentation.output_size, output_format, output),
            pending: Some(PendingSourceWork::new(SourceWork {
                label: "alpha2 RGBA presentation pass",
                conversion: true,
                pipeline: cached.pipeline.clone(),
                layout: cached.bind_group_layout.clone(),
                textures: [(0, source_view.clone())].into_iter().collect(),
                uniform_binding: 1,
                uniform: uniform_bytes,
                sampler: Some(self.linear_sampler.group.clone()),
                output_view,
                output_size: presentation.output_size,
                work: conversion_work(
                    presentation,
                    self.presentation_filter_samples(),
                    RGBA_SAMPLE_COST,
                ),
                uploads: inputs,
                external_leases: Vec::new(),
            })),
        })
    }

    /// Submits one pending source presentation now.
    ///
    /// Returns `false` when another consumer already did, or when staging or submission fails;
    /// the work then stays pending for a later frame.
    pub fn submit_pending_source(&self, pending: &PendingSourceWork) -> bool {
        let frame = self.frame_lock.hold();
        let Some(ticket) = pending.begin(&frame) else {
            return false;
        };
        let mut encoder = self.command_encoder("alpha2 source presentation encoder");
        let mut uniforms = self
            .uniform_buffers
            .acquire(self.gpu.device(), ticket.uniform_bytes());
        if ticket.encode(self, &mut encoder, &mut uniforms).is_err() {
            return false;
        }
        uniforms.flush(self.gpu.queue());
        let commands = encoder.finish();
        let Ok(held) = crate::graph_submit::stage_source_submissions(std::slice::from_ref(&ticket))
        else {
            return false;
        };
        if self.submit([commands.holding(held)]).is_err() {
            return false;
        }
        uniforms.recycle();
        ticket.complete(self, true);
        true
    }

    /// Uploads YUV planes and converts them on the GPU to premultiplied sRGB storage.
    /// Transfer decoding precedes sRGB encoding and premultiplication.
    ///
    /// # Errors
    /// An image-data error for malformed planes or alpha, and [`RenderError::UnsupportedHdr`] when
    /// [`ColorPolicy::RejectHdr`] meets an HDR source.
    #[allow(clippy::too_many_lines)]
    pub fn render_yuv420p(
        &self,
        frame: Yuv420Frame<'_>,
        policy: ColorPolicy,
    ) -> Result<(RenderedTexture, Vec<ColorDiagnostic>), RenderError> {
        self.render_yuv420p_presented(frame, SourcePresentation::identity(frame.size), policy)
    }

    fn rgba_presentation_pipeline(&self) -> Result<&CachedSampledPipeline, RenderError> {
        self.pipelines
            .rgba_present
            .get_or_create("the RGBA presentation", || {
                crate::gpu_errors::create_checked(self.gpu.device(), || {
                    let output_format = self.intermediate_format();
                    let bind_group_layout = self.gpu.device().create_bind_group_layout(
                        &wgpu::BindGroupLayoutDescriptor {
                            label: Some("alpha2 RGBA presentation layout"),
                            entries: &[
                                wgpu::BindGroupLayoutEntry {
                                    binding: 0,
                                    visibility: wgpu::ShaderStages::FRAGMENT,
                                    ty: wgpu::BindingType::Texture {
                                        sample_type: wgpu::TextureSampleType::Float {
                                            filterable: true,
                                        },
                                        view_dimension: wgpu::TextureViewDimension::D2,
                                        multisampled: false,
                                    },
                                    count: None,
                                },
                                wgpu::BindGroupLayoutEntry {
                                    binding: 1,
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
                                label: Some("alpha2 RGBA presentation shader"),
                                source: wgpu::ShaderSource::Wgsl(RGBA_PRESENT_WGSL.into()),
                            });
                    let layout =
                        self.gpu
                            .device()
                            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                                label: Some("alpha2 RGBA presentation pipeline layout"),
                                bind_group_layouts: &[
                                    Some(&bind_group_layout),
                                    Some(&self.linear_sampler.layout),
                                ],
                                immediate_size: 0,
                            });
                    let pipeline =
                        self.gpu
                            .device()
                            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                                label: Some("alpha2 RGBA presentation pipeline"),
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
                                    entry_point: Some("fs"),
                                    targets: &[Some(output_format.into())],
                                    compilation_options: wgpu::PipelineCompilationOptions::default(
                                    ),
                                }),
                                primitive: wgpu::PrimitiveState::default(),
                                depth_stencil: None,
                                multisample: wgpu::MultisampleState::default(),
                                multiview_mask: None,
                                cache: None,
                            });
                    CachedSampledPipeline {
                        bind_group_layout,
                        pipeline,
                    }
                })
            })
    }

    /// Uploads and converts YUV420P with crop, sample aspect, rotation, scaling (bilinear,
    /// footprint-averaged when shrinking) and transparent contain placement on the GPU.
    ///
    /// # Errors
    /// An image-data error for malformed planes, metadata or alpha, and
    /// [`RenderError::UnsupportedHdr`] when [`ColorPolicy::RejectHdr`] meets an HDR source.
    #[allow(clippy::too_many_lines, clippy::cast_possible_truncation)]
    pub fn render_yuv420p_presented(
        &self,
        frame: Yuv420Frame<'_>,
        presentation: SourcePresentation,
        policy: ColorPolicy,
    ) -> Result<(RenderedTexture, Vec<ColorDiagnostic>), RenderError> {
        let (prepared, diagnostics) =
            self.prepare_yuv420p_presented(frame, presentation, policy)?;
        let (texture, pending) = prepared.into_parts();
        if let Some(pending) = pending {
            self.submit_pending_source(&pending);
        }
        Ok((texture, diagnostics))
    }

    /// Uploads YUV420 planes and defers their conversion to the first consuming frame's encoder.
    ///
    /// # Errors
    /// An image-data error for malformed input, and [`RenderError::UnsupportedHdr`] when
    /// [`ColorPolicy::RejectHdr`] meets an HDR source.
    #[allow(clippy::too_many_lines, clippy::cast_possible_truncation)]
    pub fn prepare_yuv420p_presented(
        &self,
        frame: Yuv420Frame<'_>,
        presentation: SourcePresentation,
        policy: ColorPolicy,
    ) -> Result<(PreparedSourceTexture, Vec<ColorDiagnostic>), RenderError> {
        self.prepare_yuv_presented(frame.into(), presentation, policy)
    }

    /// Uploads planar or semi-planar YCbCr of any supported subsampling and depth, prepared like
    /// [`Self::prepare_yuv420p_presented`].
    ///
    /// Samples above 8 bits upload as 16-bit normalized textures, or as `u16` containers the GPU
    /// normalizes on devices without them.
    ///
    /// # Errors
    /// An image-data error for an unsupported format or malformed planes, and
    /// [`RenderError::UnsupportedHdr`] when [`ColorPolicy::RejectHdr`] meets an HDR source.
    pub fn prepare_yuv_presented(
        &self,
        frame: YuvFrame<'_>,
        presentation: SourcePresentation,
        policy: ColorPolicy,
    ) -> Result<(PreparedSourceTexture, Vec<ColorDiagnostic>), RenderError> {
        let mut diagnostics = Vec::new();
        let color = frame.color.unwrap_or_else(|| {
            diagnostics.push(ColorDiagnostic::MissingMetadataFallback);
            ColorMetadata::UNDECLARED
        });
        let tone = match hdr_handling(color, policy, &mut diagnostics)? {
            HdrHandling::Sdr => None,
            HdrHandling::ToneMap(tone) => Some(tone),
            HdrHandling::Skip => {
                return self
                    .render_solid(presentation.output_size, Color::rgba(0.0, 0.0, 0.0, 0.0))
                    .map(|texture| {
                        (
                            PreparedSourceTexture {
                                texture,
                                pending: None,
                            },
                            diagnostics,
                        )
                    });
            }
        };
        let format = frame.format;
        if !frame.alpha.is_finite()
            || !(0.0..=1.0).contains(&frame.alpha)
            || !format.is_supported()
            || format.alpha != frame.alpha_plane.is_some()
        {
            return Err(RenderError::InvalidImageData);
        }
        self.validate_size(presentation.output_size)?;
        validate_presentation(frame.size, presentation)?;
        let storage = if format.bytes_per_sample() == 1 {
            PlaneStorage::Unorm8
        } else if self
            .features
            .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM)
        {
            PlaneStorage::Unorm16
        } else {
            PlaneStorage::Uint16
        };
        let (chroma_width, chroma_height) = format.chroma_size(frame.size.width, frame.size.height);
        let pairs = if format.interleaved_chroma { 2 } else { 1 };
        let plane_specs = [
            ("alpha2 Y plane", frame.size.width, frame.size.height, 1_u32),
            ("alpha2 U plane", chroma_width, chroma_height, pairs),
            ("alpha2 V plane", chroma_width, chroma_height, 1),
        ];
        let mut uploads = Vec::with_capacity(format.plane_count());
        let alpha_spec = ("alpha2 A plane", frame.size.width, frame.size.height, 1_u32);
        for (plane, (label, width, height, samples)) in frame
            .planes
            .iter()
            .zip(plane_specs)
            .take(format.color_plane_count())
            .chain(frame.alpha_plane.iter().map(|plane| (plane, alpha_spec)))
        {
            let row_bytes = width
                .checked_mul(samples)
                .and_then(|row| row.checked_mul(format.bytes_per_sample()))
                .ok_or(RenderError::InvalidImageData)?;
            validate_plane(plane.bytes, plane.stride, row_bytes, height)?;
            uploads.push(upload_plane(
                self,
                label,
                *plane,
                (width, height),
                storage.texture_format(samples == 2),
            )?);
        }
        let mut views = uploads
            .iter()
            .map(|upload| upload.view().clone())
            .collect::<Vec<_>>();
        let alpha_view = format.alpha.then(|| views.pop()).flatten();
        let planes = GpuVideoPlanes {
            y: &views[0],
            chroma: &views[1],
            v: views.get(2),
            format,
            size: frame.size,
            alpha: frame.alpha,
            color: Some(color),
        };
        let prepared = self.prepare_gpu_yuv_presented_inner(
            planes,
            alpha_view.as_ref(),
            presentation,
            tone,
            storage,
            uploads,
            Vec::new(),
        )?;
        Ok((prepared, diagnostics))
    }

    /// Prepares conversion of native GPU video planes without a CPU copy.
    ///
    /// The lease is held until queue completion. I420 takes three R8 views; NV12 takes R8 luma and
    /// RG8 chroma. An `alpha_plane` is uploaded, and `planes.format` must then have
    /// [`YuvFormat::alpha`].
    ///
    /// # Errors
    /// An image-data error for an invalid plane contract or an alpha plane short of the visible
    /// rect, and [`RenderError::UnsupportedHdr`] when [`ColorPolicy::RejectHdr`] meets an HDR
    /// source.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn prepare_gpu_yuv_presented(
        &self,
        planes: GpuVideoPlanes<'_>,
        presentation: SourcePresentation,
        policy: ColorPolicy,
        lease: Arc<dyn ExternalTextureLease>,
        alpha_plane: Option<CpuAlphaPlane<'_>>,
    ) -> Result<(PreparedSourceTexture, Vec<ColorDiagnostic>), RenderError> {
        let mut diagnostics = Vec::new();
        let color = planes.color.unwrap_or_else(|| {
            diagnostics.push(ColorDiagnostic::MissingMetadataFallback);
            ColorMetadata::UNDECLARED
        });
        let tone = match hdr_handling(color, policy, &mut diagnostics)? {
            HdrHandling::Sdr => None,
            HdrHandling::ToneMap(tone) => Some(tone),
            HdrHandling::Skip => {
                return self
                    .render_solid(presentation.output_size, Color::rgba(0.0, 0.0, 0.0, 0.0))
                    .map(|texture| {
                        (
                            PreparedSourceTexture {
                                texture,
                                pending: None,
                            },
                            diagnostics,
                        )
                    });
            }
        };
        let planes = GpuVideoPlanes {
            color: Some(color),
            ..planes
        };
        let storage = if planes.format.bytes_per_sample() == 1 {
            PlaneStorage::Unorm8
        } else {
            PlaneStorage::Unorm16
        };
        let alpha_upload = alpha_plane
            .map(|alpha| {
                let (width, height) = (alpha.size.width, alpha.size.height);
                let visible = presentation.visible_rect;
                let short_of_visible = visible
                    .x
                    .checked_add(visible.width)
                    .is_none_or(|right| width < right)
                    || visible
                        .y
                        .checked_add(visible.height)
                        .is_none_or(|bottom| height < bottom);
                if width > planes.size.width || height > planes.size.height || short_of_visible {
                    return Err(RenderError::InvalidImageData);
                }
                let row_bytes = width
                    .checked_mul(planes.format.bytes_per_sample())
                    .ok_or(RenderError::InvalidImageData)?;
                validate_plane(alpha.plane.bytes, alpha.plane.stride, row_bytes, height)?;
                upload_plane_region(
                    self,
                    "alpha2 A plane",
                    alpha.plane,
                    (width, height),
                    (planes.size.width, planes.size.height),
                    storage.texture_format(false),
                )
            })
            .transpose()?;
        let alpha_view = alpha_upload.as_ref().map(|upload| upload.view().clone());
        let prepared = self.prepare_gpu_yuv_presented_inner(
            planes,
            alpha_view.as_ref(),
            presentation,
            tone,
            storage,
            alpha_upload.into_iter().collect(),
            vec![lease],
        )?;
        Ok((prepared, diagnostics))
    }

    pub(crate) fn prepare_pilot_conversion(
        &self,
        planes: GpuVideoPlanes<'_>,
        size: RenderSize,
    ) -> Result<PreparedSourceTexture, RenderError> {
        self.prepare_gpu_yuv_presented_inner(
            planes,
            None,
            SourcePresentation::identity(size),
            None,
            PlaneStorage::Unorm8,
            Vec::new(),
            Vec::new(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_gpu_yuv_presented_inner(
        &self,
        planes: GpuVideoPlanes<'_>,
        alpha_plane: Option<&wgpu::TextureView>,
        presentation: SourcePresentation,
        tone: Option<HdrToneMap>,
        storage: PlaneStorage,
        uploads: Vec<UploadTexture>,
        external_leases: Vec<Arc<dyn ExternalTextureLease>>,
    ) -> Result<PreparedSourceTexture, RenderError> {
        if !planes.alpha.is_finite() || !(0.0..=1.0).contains(&planes.alpha) {
            return Err(RenderError::InvalidImageData);
        }
        if !planes.format.is_supported()
            || planes.format.interleaved_chroma == planes.v.is_some()
            || planes.format.alpha != alpha_plane.is_some()
        {
            return Err(RenderError::InvalidImageData);
        }
        self.validate_size(planes.size)?;
        self.validate_size(presentation.output_size)?;
        validate_presentation(planes.size, presentation)?;
        let color = planes.color.unwrap_or_default();
        let output_format = self.intermediate_format();
        let output = self.textures.acquire(
            self.gpu.device(),
            presentation.output_size,
            output_format,
            "alpha2 YUV conversion target",
        );
        let output_view = output.view().clone();
        let cached = self.yuv_pipeline(storage == PlaneStorage::Uint16)?;
        let uniform_bytes = uniform_bytes(
            color,
            tone,
            planes.alpha,
            planes.size,
            presentation,
            planes.format,
            storage.code_scale(planes.format),
            self.presentation_filter_samples(),
        );
        let textures = [
            (0, planes.y),
            (1, planes.chroma),
            (2, planes.v.unwrap_or(planes.chroma)),
            (4, alpha_plane.unwrap_or(planes.y)),
        ]
        .into_iter()
        .map(|(binding, view)| (binding, view.clone()))
        .collect();
        Ok(PreparedSourceTexture {
            texture: RenderedTexture::pooled(presentation.output_size, output_format, output),
            pending: Some(PendingSourceWork::new(SourceWork {
                label: "alpha2 YUV conversion pass",
                conversion: true,
                pipeline: cached.pipeline.clone(),
                layout: cached.bind_group_layout.clone(),
                textures,
                uniform_binding: 3,
                uniform: uniform_bytes,
                sampler: Some(self.linear_sampler.group.clone()),
                output_view,
                output_size: presentation.output_size,
                work: conversion_work(
                    presentation,
                    self.presentation_filter_samples(),
                    yuv_sample_cost(planes.format),
                ),
                uploads,
                external_leases,
            })),
        })
    }
}

pub(crate) fn validate_plane(
    bytes: &[u8],
    stride: u32,
    width: u32,
    height: u32,
) -> Result<(), RenderError> {
    let required = usize::try_from(stride).ok().and_then(|stride| {
        usize::try_from(height)
            .ok()
            .and_then(|height| stride.checked_mul(height))
    });
    if stride < width || required != Some(bytes.len()) {
        Err(RenderError::InvalidImageData)
    } else {
        Ok(())
    }
}

fn texture_bytes(size: RenderSize, format: wgpu::TextureFormat) -> u64 {
    let block = format.block_copy_size(None).unwrap_or(4);
    u64::from(size.width)
        .saturating_mul(u64::from(size.height))
        .saturating_mul(u64::from(block))
}

pub(crate) fn upload_plane(
    renderer: &Renderer,
    label: &'static str,
    plane: SourcePlane<'_>,
    size: (u32, u32),
    texture_format: wgpu::TextureFormat,
) -> Result<crate::UploadTexture, RenderError> {
    upload_plane_region(renderer, label, plane, size, size, texture_format)
}

pub(crate) fn upload_plane_region(
    renderer: &Renderer,
    label: &'static str,
    plane: SourcePlane<'_>,
    (width, height): (u32, u32),
    texture_size: (u32, u32),
    texture_format: wgpu::TextureFormat,
) -> Result<crate::UploadTexture, RenderError> {
    let size = RenderSize::new(texture_size.0, texture_size.1)?;
    renderer.validate_size(size)?;
    let texture =
        renderer
            .upload_textures
            .acquire(renderer.gpu.device(), size, texture_format, label);
    renderer.gpu.queue().write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: texture.texture(),
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        plane.bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(plane.stride),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    Ok(texture)
}

impl Renderer {
    /// Most samples a presentation pass averages per output pixel when shrinking, matching the
    /// composite's minification budget (at most 64).
    #[allow(clippy::cast_precision_loss)]
    fn presentation_filter_samples(&self) -> f32 {
        self.quality_controls().max_filter_samples as f32
    }

    /// Bindings: Y, U or UV, V planes of `sample_type`, the uniform, and the alpha plane.
    fn yuv_bind_group_layout(&self, sample_type: wgpu::TextureSampleType) -> wgpu::BindGroupLayout {
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        self.gpu
            .device()
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("alpha2 YUV layout"),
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
                    texture(4),
                ],
            })
    }

    /// With `integer_planes`, the pipeline for 16-bit containers uploaded as unsigned integers.
    fn yuv_pipeline(&self, integer_planes: bool) -> Result<&CachedYuvPipeline, RenderError> {
        let (cache, source) = if integer_planes {
            (&self.pipelines.yuv16, YUV16_TO_LINEAR_WGSL)
        } else {
            (&self.pipelines.yuv, YUV_TO_LINEAR_WGSL)
        };
        cache.get_or_create("the YUV conversion", || {
            crate::gpu_errors::create_checked(self.gpu.device(), || {
                let bind_group_layout = self.yuv_bind_group_layout(if integer_planes {
                    wgpu::TextureSampleType::Uint
                } else {
                    wgpu::TextureSampleType::Float { filterable: true }
                });
                let shader = self
                    .gpu
                    .device()
                    .create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("alpha2 YUV conversion shader"),
                        source: wgpu::ShaderSource::Wgsl(source.into()),
                    });
                let pipeline_layout =
                    self.gpu
                        .device()
                        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                            label: Some("alpha2 YUV pipeline layout"),
                            bind_group_layouts: &[
                                Some(&bind_group_layout),
                                Some(&self.linear_sampler.layout),
                            ],
                            immediate_size: 0,
                        });
                let pipeline =
                    self.gpu
                        .device()
                        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                            label: Some("alpha2 YUV pipeline"),
                            layout: Some(&pipeline_layout),
                            vertex: wgpu::VertexState {
                                module: &shader,
                                entry_point: Some("vs"),
                                buffers: &[],
                                compilation_options: wgpu::PipelineCompilationOptions::default(),
                            },
                            fragment: Some(wgpu::FragmentState {
                                module: &shader,
                                entry_point: Some("fs_srgb"),
                                targets: &[Some(self.intermediate_format().into())],
                                compilation_options: wgpu::PipelineCompilationOptions::default(),
                            }),
                            primitive: wgpu::PrimitiveState::default(),
                            depth_stencil: None,
                            multisample: wgpu::MultisampleState::default(),
                            multiview_mask: None,
                            cache: None,
                        });
                CachedYuvPipeline {
                    bind_group_layout,
                    pipeline,
                }
            })
        })
    }
}

pub(crate) fn validate_presentation(
    source: RenderSize,
    presentation: SourcePresentation,
) -> Result<(), RenderError> {
    let visible = presentation.visible_rect;
    if visible.width == 0
        || visible.height == 0
        || presentation.sample_aspect_ratio.0 == 0
        || presentation.sample_aspect_ratio.1 == 0
        || visible
            .x
            .checked_add(visible.width)
            .is_none_or(|right| right > source.width)
        || visible
            .y
            .checked_add(visible.height)
            .is_none_or(|bottom| bottom > source.height)
    {
        Err(RenderError::InvalidImageData)
    } else {
        Ok(())
    }
}

pub(crate) enum HdrHandling {
    /// An SDR signal, decoded as SDR.
    Sdr,
    /// An HDR signal tone-mapped into the working space.
    ToneMap(HdrToneMap),
    /// An HDR signal the policy skips: a transparent picture.
    Skip,
}

/// How `policy` handles `color`; records the diagnostic.
pub(crate) fn hdr_handling(
    color: ColorMetadata,
    policy: ColorPolicy,
    diagnostics: &mut Vec<ColorDiagnostic>,
) -> Result<HdrHandling, RenderError> {
    if !crate::is_hdr(color) {
        return Ok(HdrHandling::Sdr);
    }
    match policy {
        ColorPolicy::RejectHdr => {
            diagnostics.push(ColorDiagnostic::UnsupportedHdr);
            Err(RenderError::UnsupportedHdr)
        }
        ColorPolicy::WarnHdr => {
            diagnostics.push(ColorDiagnostic::UnsupportedHdr);
            Ok(HdrHandling::Skip)
        }
        ColorPolicy::ToneMapHdr(tone) => {
            diagnostics.push(ColorDiagnostic::ToneMappedHdr);
            Ok(HdrHandling::ToneMap(tone))
        }
    }
}

/// Clockwise quarter turns in bits 0-1; bit 2 set when the picture is mirrored first.
fn orientation_uniform(orientation: Orientation) -> u32 {
    orientation.rotation.quarter_turns() | (u32::from(orientation.mirror) << 2)
}

fn draw_rect(presentation: SourcePresentation) -> [f64; 4] {
    let visible = presentation.visible_rect;
    let sar = f64::from(presentation.sample_aspect_ratio.0)
        / f64::from(presentation.sample_aspect_ratio.1);
    let unrotated_width = f64::from(visible.width) * sar;
    let unrotated_height = f64::from(visible.height);
    let (display_width, display_height) = if presentation.orientation.rotation.swaps_axes() {
        (unrotated_height, unrotated_width)
    } else {
        (unrotated_width, unrotated_height)
    };
    let canvas_width = f64::from(presentation.canvas.width);
    let canvas_height = f64::from(presentation.canvas.height);
    let scale = (canvas_width / display_width).min(canvas_height / display_height);
    let draw_width = display_width * scale;
    let draw_height = display_height * scale;
    let draw_x = (canvas_width - draw_width) * 0.5;
    let draw_y = (canvas_height - draw_height) * 0.5;
    let stored_x = f64::from(presentation.output_size.width) / canvas_width;
    let stored_y = f64::from(presentation.output_size.height) / canvas_height;
    [
        draw_x * stored_x,
        draw_y * stored_y,
        draw_width * stored_x,
        draw_height * stored_y,
    ]
}

fn displayed_extent(presentation: SourcePresentation) -> (u32, u32) {
    let visible = presentation.visible_rect;
    if presentation.orientation.rotation.swaps_axes() {
        (visible.height, visible.width)
    } else {
        (visible.width, visible.height)
    }
}

pub(crate) const ONE_SAMPLE_REDUCTION: f32 = 1.4;

/// Mirrors `filter_grid` in yuv-to-linear.wesl and rgba-present.wesl.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn filter_samples(presentation: SourcePresentation, max_filter_samples: f32) -> u64 {
    let (extent_x, extent_y) = displayed_extent(presentation);
    let [_, _, draw_width, draw_height] = draw_rect(presentation);
    let wanted = |extent: u32, drawn: f64| {
        let footprint = f64::from(extent) / drawn;
        if footprint > f64::from(ONE_SAMPLE_REDUCTION) {
            (footprint - 0.0001).ceil().clamp(1.0, MAX_FILTER_TAPS)
        } else {
            1.0
        }
    };
    let budget = f64::from(max_filter_samples).clamp(1.0, 64.0);
    let columns = wanted(extent_x, draw_width).min(budget);
    let rows = wanted(extent_y, draw_height).min((budget / columns).floor().max(1.0));
    (columns * rows) as u64
}

const RGBA_SAMPLE_COST: crate::effect_cost::EffectCost =
    crate::effect_cost::EffectCost::fixed(1, 3);

fn yuv_sample_cost(format: YuvFormat) -> crate::effect_cost::EffectCost {
    crate::effect_cost::EffectCost::fixed(
        u64::try_from(format.plane_count()).unwrap_or(u64::MAX),
        3,
    )
}

pub(crate) fn conversion_work(
    presentation: SourcePresentation,
    max_filter_samples: f32,
    sample: crate::effect_cost::EffectCost,
) -> crate::FrameCost {
    crate::FrameCost::of(
        sample.times(filter_samples(presentation, max_filter_samples)),
        presentation.output_size.pixels(),
    )
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub(crate) fn presentation_uniform_bytes(
    source: RenderSize,
    presentation: SourcePresentation,
    encoding: PresentedEncoding,
    max_filter_samples: f32,
) -> Vec<u8> {
    let visible = presentation.visible_rect;
    let [draw_x, draw_y, draw_width, draw_height] = draw_rect(presentation);
    let values = [
        presentation.output_size.width as f32,
        presentation.output_size.height as f32,
        source.width as f32,
        source.height as f32,
        visible.x as f32,
        visible.y as f32,
        visible.width as f32,
        visible.height as f32,
        draw_x as f32,
        draw_y as f32,
        draw_width as f32,
        draw_height as f32,
    ];
    let mut bytes = Vec::with_capacity(64);
    for value in values {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    bytes.extend_from_slice(&orientation_uniform(presentation.orientation).to_ne_bytes());
    let mode = match encoding {
        PresentedEncoding::Srgb(SourceAlpha::Straight) => 0_u32,
        PresentedEncoding::Srgb(SourceAlpha::Premultiplied) => 1,
        PresentedEncoding::Linear => 2,
    };
    bytes.extend_from_slice(&mode.to_ne_bytes());
    bytes.extend_from_slice(&max_filter_samples.to_ne_bytes());
    bytes.extend_from_slice(&[0; 4]);
    bytes
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::too_many_arguments
)]
pub(crate) fn uniform_bytes(
    color: ColorMetadata,
    tone: Option<HdrToneMap>,
    alpha: f32,
    source: RenderSize,
    presentation: SourcePresentation,
    format: YuvFormat,
    code_scale: f32,
    max_filter_samples: f32,
) -> Vec<u8> {
    let mut bytes = color_uniform_bytes(color, tone, alpha, format.bit_depth, code_scale);
    // Whether an alpha plane is read, and the scale to full range.
    let (alpha_plane, alpha_scale) = if format.alpha {
        (1_u32, code_scale)
    } else {
        (0, 0.0)
    };
    bytes[88..92].copy_from_slice(&alpha_plane.to_ne_bytes());
    bytes[92..96].copy_from_slice(&alpha_scale.to_ne_bytes());
    let visible = presentation.visible_rect;
    let [draw_x, draw_y, draw_width, draw_height] = draw_rect(presentation);
    let (chroma_width, chroma_height) = format.chroma_size(source.width, source.height);
    let chroma_size = [chroma_width as f32, chroma_height as f32];
    let factor_x = (1_u32 << format.chroma_shift_x) as f32;
    let factor_y = (1_u32 << format.chroma_shift_y) as f32;
    // A co-sited chroma sample sits `factor / 2 - 0.5` luma samples before its group's centre.
    let (cosited_x, cosited_y) = match presentation.chroma_siting.resolved_for(format) {
        ChromaLocation::Left => (true, false),
        ChromaLocation::TopLeft => (true, true),
        ChromaLocation::Unspecified | ChromaLocation::Center => (false, false),
    };
    let chroma_offset = [
        if cosited_x { factor_x * 0.5 - 0.5 } else { 0.0 },
        if cosited_y { factor_y * 0.5 - 0.5 } else { 0.0 },
    ];
    let presentation_values = [
        presentation.output_size.width as f32,
        presentation.output_size.height as f32,
        source.width as f32,
        source.height as f32,
        visible.x as f32,
        visible.y as f32,
        visible.width as f32,
        visible.height as f32,
        draw_x as f32,
        draw_y as f32,
        draw_width as f32,
        draw_height as f32,
        chroma_size[0],
        chroma_size[1],
        chroma_offset[0],
        chroma_offset[1],
    ];
    for value in presentation_values {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    bytes.extend_from_slice(&orientation_uniform(presentation.orientation).to_ne_bytes());
    let plane_layout = u32::from(format.interleaved_chroma);
    bytes.extend_from_slice(&plane_layout.to_ne_bytes());
    for scale in [1.0 / factor_x, 1.0 / factor_y] {
        bytes.extend_from_slice(&scale.to_ne_bytes());
    }
    bytes.extend(hdr_uniform_bytes(color, tone));
    for bound in chroma_window(visible, format) {
        bytes.extend_from_slice(&bound.to_ne_bytes());
    }
    for value in [max_filter_samples, 0.0, 0.0, 0.0] {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    bytes
}

/// First and last chroma sample centres (`[x0, y0, x1, y1]`) whose luma group reaches into
/// `visible`.
///
/// Chroma sampling is clamped to these so decoder-surface padding never bleeds into the last
/// row or column.
#[allow(clippy::cast_precision_loss)]
fn chroma_window(visible: Rect, format: YuvFormat) -> [f32; 4] {
    let first = |origin: u32, shift: u8| (origin >> shift) as f32 + 0.5;
    let last =
        |origin: u32, length: u32, shift: u8| (origin + length).div_ceil(1 << shift) as f32 - 0.5;
    [
        first(visible.x, format.chroma_shift_x),
        first(visible.y, format.chroma_shift_y),
        last(visible.x, visible.width, format.chroma_shift_x),
        last(visible.y, visible.height, format.chroma_shift_y),
    ]
}

/// HDR uniform part: primaries matrix to BT.709, tone-map peaks and their PQ codes, HLG system
/// gamma.
fn hdr_uniform_bytes(color: ColorMetadata, tone: Option<HdrToneMap>) -> Vec<u8> {
    let gamut = crate::hdr::gamut_matrix(color.primaries, ColorPrimaries::Bt709);
    let tone = tone.unwrap_or_default();
    #[allow(clippy::cast_precision_loss)]
    let peak = tone.source_peak_nits as f32;
    let white = crate::hdr::SDR_WHITE_NITS;
    let gamma = 1.2 + 0.42 * libm::log10f(peak / 1_000.0);
    let mut bytes = Vec::with_capacity(80);
    for value in gamut
        .into_iter()
        .flat_map(|row| [row[0], row[1], row[2], 0.0])
        .chain([
            peak,
            white,
            crate::hdr::pq_inverse_eotf(peak),
            crate::hdr::pq_inverse_eotf(white),
            gamma,
            0.0,
            0.0,
            0.0,
        ])
    {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    bytes
}

fn color_uniform_bytes(
    color: ColorMetadata,
    tone: Option<HdrToneMap>,
    alpha: f32,
    bit_depth: u8,
    code_scale: f32,
) -> Vec<u8> {
    // 0 = SDR with the sRGB EOTF; 1 = PQ and 2 = HLG via the tone map.
    let transfer: u32 = match (tone, color.transfer) {
        (Some(_), TransferFunction::Pq) => 1,
        (Some(_), TransferFunction::Hlg) => 2,
        _ => 0,
    };
    if color.matrix == ColorMatrix::Rgb {
        return identity_rgb_uniform_bytes(alpha, transfer, code_scale);
    }
    let (kr, kb) = color
        .matrix
        .luma_weights()
        .expect("RGB components are handled above");
    let kg = 1.0 - kr - kb;
    let rows = [
        [1.0, 0.0, 2.0 * (1.0 - kr), 0.0],
        [
            1.0,
            -2.0 * kb * (1.0 - kb) / kg,
            -2.0 * kr * (1.0 - kr) / kg,
            0.0,
        ],
        [1.0, 2.0 * (1.0 - kb), 0.0, 0.0],
    ];
    let (scale, offset) = range_scale_offset(color.range, bit_depth, code_scale);
    let mut bytes = Vec::with_capacity(96);
    for value in rows.into_iter().flatten().chain(scale).chain(offset) {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    bytes.extend_from_slice(&transfer.to_ne_bytes());
    bytes.extend_from_slice(&alpha.to_ne_bytes());
    bytes.extend_from_slice(&[0; 8]);
    bytes
}

/// Component scale and offset mapping sampled codes to normalized YCbCr.
///
/// Levels come from [`ColorRange::levels`](alpha2_media::ColorRange::levels), shared with export.
/// `code` is [`PlaneStorage::code_scale`].
fn range_scale_offset(range: ColorRange, depth: u8, code: f32) -> ([f32; 4], [f32; 4]) {
    let levels = range.levels(depth);
    let (luma_scale, chroma_scale) = match range {
        ColorRange::Full => (code, code),
        ColorRange::Limited => (
            code * levels.maximum / levels.luma_span,
            code * levels.maximum / levels.chroma_span,
        ),
    };
    let chroma_offset = 0.0 - levels.chroma_center / levels.chroma_span;
    (
        [luma_scale, chroma_scale, chroma_scale, 0.0],
        [
            0.0 - levels.luma_black / levels.luma_span,
            chroma_offset,
            chroma_offset,
            0.0,
        ],
    )
}

/// The identity matrix over RGB codes; `code` is [`PlaneStorage::code_scale`]. The range flag is
/// ignored: untagged RGB reads as limited, and RGB codes are always full range.
fn identity_rgb_uniform_bytes(alpha: f32, transfer: u32, code: f32) -> Vec<u8> {
    let rows = [
        [1.0_f32, 0.0, 0.0, 0.0],
        [0.0_f32, 1.0, 0.0, 0.0],
        [0.0_f32, 0.0, 1.0, 0.0],
    ];
    let mut bytes = Vec::with_capacity(96);
    for value in rows
        .into_iter()
        .flatten()
        .chain([code, code, code, 0.0])
        .chain([0.0; 4])
    {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    bytes.extend_from_slice(&transfer.to_ne_bytes());
    bytes.extend_from_slice(&alpha.to_ne_bytes());
    bytes.extend_from_slice(&[0; 8]);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use alpha2_media::{ColorPrimaries, DynamicRange};

    #[test]
    fn parked_leases_are_dropped_only_when_drained() {
        // Runs under the decoder queue lock; dropping an `FFmpeg` frame here would deadlock.
        #[derive(Debug)]
        struct CountingLease(Arc<std::sync::atomic::AtomicUsize>);

        impl Drop for CountingLease {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Release);
            }
        }

        impl ExternalTextureLease for CountingLease {
            fn retained_bytes(&self) -> u64 {
                0
            }
        }

        let drops = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let retired = RetiredLeases::default();
        let lease: Arc<dyn ExternalTextureLease> = Arc::new(CountingLease(Arc::clone(&drops)));
        let ticket = retired.await_completion();
        retired.park(ticket, vec![lease]);
        assert_eq!(drops.load(Ordering::Acquire), 0, "parking must not release");
        retired.drain();
        assert_eq!(drops.load(Ordering::Acquire), 1, "drain must release");
        retired.drain();
        assert_eq!(drops.load(Ordering::Acquire), 1, "drain must be idempotent");
    }

    #[test]
    fn ten_bit_limited_range_normalizes_the_p010_container() {
        let (scale, offset) = range_scale_offset(
            ColorRange::Limited,
            10,
            PlaneStorage::Unorm16.code_scale(YuvFormat::P010),
        );
        // A limited-range 10-bit black sample is code 64, stored as 64 << 6.
        let black = f32::from(64_u16 << 6) / 65535.0;
        assert!((black * scale[0] + offset[0]).abs() < 1e-4);
        // Nominal white is code 940.
        let white = f32::from(940_u16 << 6) / 65535.0;
        assert!((white * scale[0] + offset[0] - 1.0).abs() < 1e-4);
        // Neutral chroma is code 512.
        let neutral = f32::from(512_u16 << 6) / 65535.0;
        assert!((neutral * scale[1] + offset[1]).abs() < 1e-4);
    }

    #[test]
    fn integer_containers_take_the_scale_normalized_ones_do() {
        // The integer build reads `container / 65535`, as an R16Unorm texture samples it.
        for format in [YuvFormat::planar(1, 1, 10), YuvFormat::P010] {
            assert_eq!(
                PlaneStorage::Uint16.code_scale(format).to_bits(),
                PlaneStorage::Unorm16.code_scale(format).to_bits()
            );
        }
        assert_eq!(
            PlaneStorage::Uint16.texture_format(false),
            wgpu::TextureFormat::R16Uint
        );
        assert_eq!(
            PlaneStorage::Uint16.texture_format(true),
            wgpu::TextureFormat::Rg16Uint
        );
    }

    #[test]
    fn eight_bit_range_constants_are_unchanged() {
        let bits = |values: [f32; 4]| values.map(f32::to_bits);
        let (scale, offset) = range_scale_offset(ColorRange::Limited, 8, 1.0);
        assert_eq!(
            bits(scale),
            bits([255.0 / 219.0, 255.0 / 224.0, 255.0 / 224.0, 0.0])
        );
        assert_eq!(
            bits(offset),
            bits([-16.0 / 219.0, -128.0 / 224.0, -128.0 / 224.0, 0.0])
        );
        let (scale, offset) = range_scale_offset(ColorRange::Full, 8, 1.0);
        assert_eq!(bits(scale), bits([1.0, 1.0, 1.0, 0.0]));
        assert_eq!(
            bits(offset),
            bits([0.0, -128.0 / 255.0, -128.0 / 255.0, 0.0])
        );
    }

    #[test]
    fn rgb_uniform_uses_identity_matrix_without_chroma_offsets() {
        let bytes = uniform_bytes(
            ColorMetadata {
                primaries: ColorPrimaries::Bt709,
                transfer: TransferFunction::Srgb,
                matrix: ColorMatrix::Rgb,
                range: ColorRange::Limited,
                dynamic_range: DynamicRange::Sdr,
            },
            None,
            1.0,
            RenderSize::new(2, 2).expect("size"),
            SourcePresentation::identity(RenderSize::new(2, 2).expect("size")),
            YuvFormat::I420,
            1.0,
            64.0,
        );
        let floats = bytes[..80]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_ne_bytes(*bytes))
            .collect::<Vec<_>>();
        assert_eq!(
            floats.into_iter().map(f32::to_bits).collect::<Vec<_>>(),
            vec![
                1.0, 0.0, 0.0, 0.0, // matrix row 0
                0.0, 1.0, 0.0, 0.0, // matrix row 1
                0.0, 0.0, 1.0, 0.0, // matrix row 2
                1.0, 1.0, 1.0, 0.0, // component scale
                0.0, 0.0, 0.0, 0.0, // component offset
            ]
            .into_iter()
            .map(f32::to_bits)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn an_unspecified_siting_of_horizontally_subsampled_chroma_is_left() {
        let size = RenderSize::new(16, 4).expect("size");
        let bytes = |format, siting| {
            uniform_bytes(
                ColorMetadata::EXPORT,
                None,
                1.0,
                size,
                SourcePresentation {
                    chroma_siting: siting,
                    ..SourcePresentation::identity(size)
                },
                format,
                1.0,
                64.0,
            )
        };
        for format in [YuvFormat::planar(1, 0, 10), YuvFormat::planar(2, 0, 8)] {
            assert_eq!(
                bytes(format, ChromaLocation::Unspecified),
                bytes(format, ChromaLocation::Left),
                "{format:?}"
            );
        }
        assert_eq!(
            bytes(YuvFormat::I420, ChromaLocation::Unspecified),
            bytes(YuvFormat::I420, ChromaLocation::Center)
        );
        assert_ne!(
            bytes(YuvFormat::I420, ChromaLocation::Unspecified),
            bytes(YuvFormat::I420, ChromaLocation::Left)
        );
    }

    #[test]
    fn rgb_uniform_scales_ten_bit_codes_to_full_range() {
        let code_scale = 65535.0 / 1023.0;
        let bytes = uniform_bytes(
            ColorMetadata {
                primaries: ColorPrimaries::Bt2020,
                transfer: TransferFunction::Bt709,
                matrix: ColorMatrix::Rgb,
                range: ColorRange::Full,
                dynamic_range: DynamicRange::Sdr,
            },
            None,
            1.0,
            RenderSize::new(2, 2).expect("size"),
            SourcePresentation::identity(RenderSize::new(2, 2).expect("size")),
            YuvFormat::planar(0, 0, 10),
            code_scale,
            64.0,
        );
        let scale = bytes[48..64]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_ne_bytes(*bytes).to_bits())
            .collect::<Vec<_>>();
        assert_eq!(
            scale,
            [code_scale, code_scale, code_scale, 0.0].map(f32::to_bits)
        );
    }

    #[test]
    fn the_chroma_window_is_the_visible_pictures_chroma() {
        let window = |x, y, width, height, format| {
            chroma_window(
                Rect {
                    x,
                    y,
                    width,
                    height,
                },
                format,
            )
            .map(f32::to_bits)
        };
        let bits = |bounds: [f32; 4]| bounds.map(f32::to_bits);
        // 1080p decoded into 1920 x 1088: chroma rows 540..544 are padding.
        assert_eq!(
            window(0, 0, 1920, 1080, YuvFormat::I420),
            bits([0.5, 0.5, 959.5, 539.5])
        );
        // 1366 wide in a 1376 surface: the last column's chroma is sample 682.
        assert_eq!(
            window(0, 0, 1366, 768, YuvFormat::I420),
            bits([0.5, 0.5, 682.5, 383.5])
        );
        // An odd crop keeps the chroma sample its first luma column shares.
        assert_eq!(
            window(1, 3, 5, 4, YuvFormat::I420),
            bits([0.5, 1.5, 2.5, 3.5])
        );
        assert_eq!(
            window(2, 1, 3, 2, YuvFormat::planar(0, 0, 8)),
            bits([2.5, 1.5, 4.5, 2.5])
        );
    }
}
