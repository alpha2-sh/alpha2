use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::decode::{
    DecodeCursorKey, DecodedFollowing, DecodedFrameSet, DecodedSourceFrame, Route,
    decode_cursor_key, route,
};
use crate::error::HostPipelineError;
use alpha2_engine::{Following, FollowingFrame, FrameProvider};
use alpha2_eval::{OpaqueSource, SourceReductions};
use alpha2_media::{
    CancelToken, DecodeEvent, DecodeRequest, DecodeRequestKind, DecodedVideoFrame, Decoder,
    PixelFormat, SourceId,
};
use alpha2_model::{MediaKind, Project};
#[cfg(all(target_os = "windows", feature = "hwdecode"))]
use alpha2_native::D3D12FrameLease;
#[cfg(all(target_os = "macos", feature = "hwdecode"))]
use alpha2_native::VideoToolboxFrameLease;
#[cfg(all(target_os = "linux", feature = "hwdecode"))]
use alpha2_native::VulkanFrameLease;
use alpha2_native::{NativeDecoder, NativeVideoFrame};
#[cfg(all(target_os = "windows", feature = "hwdecode"))]
use alpha2_native_gpu::{D3D12CopyLease, SharedD3D12Context, SurfaceBudget, SurfaceReservation};
#[cfg(all(target_os = "macos", feature = "hwdecode"))]
use alpha2_native_gpu::{MetalImportLease, SharedMetalContext, SurfaceBudget, SurfaceReservation};
#[cfg(all(target_os = "linux", feature = "hwdecode"))]
use alpha2_native_gpu::{
    SharedVulkanContext, SurfaceBudget, SurfaceReservation, VulkanImportLease,
};
use alpha2_render::{
    ColorPolicy, PendingSourceWork, RenderCacheKey, RenderSize, RenderedTexture, Renderer,
    SourceFit, SourcePlane, SourcePresentation, SourceView, YuvFrame,
};
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
use alpha2_render::{ExternalTextureLease, GpuVideoPlanes};
use alpha2_time::MediaTime;

pub struct NativeUpload {
    pub texture: UploadedTexture,
    /// The frame reached the GPU as YUV planes rather than as RGBA.
    pub direct_yuv: bool,
    pub surface_budget_stalled: bool,
    pub timings: SourceUploadTimings,
}

/// `sourceConvertUploadMs` mixes a software plane copy, a surface import, and budget waits; the
/// decode comparison needs them apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SourceUploadTimings {
    pub cpu_plane_upload: Duration,
    pub gpu_import: Duration,
    /// Blocked reclaiming decoder surfaces before this frame could reserve.
    pub surface_budget_wait: Duration,
}

impl SourceUploadTimings {
    #[must_use]
    pub fn merged(self, other: Self) -> Self {
        Self {
            cpu_plane_upload: self.cpu_plane_upload.saturating_add(other.cpu_plane_upload),
            gpu_import: self.gpu_import.saturating_add(other.gpu_import),
            surface_budget_wait: self
                .surface_budget_wait
                .saturating_add(other.surface_budget_wait),
        }
    }
}

#[derive(Debug)]
pub(crate) enum SurfaceError {
    /// The frame's own failure (an import or per-frame allocation); its pixels can still be
    /// downloaded and uploaded.
    Import(HostPipelineError),
    /// The device or the surface budget could not serve the frame. A download waits on the same
    /// device with no timeout, so falling back would turn a bounded `GPU_TIMEOUT` into a hang.
    Device(HostPipelineError),
}

impl SurfaceError {
    pub(crate) fn into_error(self) -> HostPipelineError {
        match self {
            Self::Import(error) | Self::Device(error) => error,
        }
    }
}

impl From<HostPipelineError> for SurfaceError {
    /// A failure is the frame's own unless it names a device fault.
    fn from(error: HostPipelineError) -> Self {
        if error.is_device_fault() {
            Self::Device(error)
        } else {
            Self::Import(error)
        }
    }
}

impl From<&str> for SurfaceError {
    fn from(message: &str) -> Self {
        Self::Import(HostPipelineError::new(message))
    }
}

#[cfg(test)]
#[cfg_attr(
    not(all(
        any(target_os = "linux", target_os = "macos"),
        feature = "hwencode",
        feature = "hwdecode"
    )),
    allow(
        dead_code,
        reason = "only the hardware tests inject a fault, and only where a GPU-resident export imports decoder surfaces"
    )
)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum InjectedSurfaceFault {
    /// As a failed per-frame allocation does.
    Import,
    EmptyBudget,
}

#[cfg(test)]
thread_local! {
    /// Taken by the next [`crate::host::Host::export_gpu_frames`] on this thread.
    pub(crate) static INJECT_SURFACE_FAULT: std::cell::Cell<Option<InjectedSurfaceFault>> =
        const { std::cell::Cell::new(None) };
}

/// A source texture with the GPU work it still waits on before it may be sampled.
pub struct UploadedTexture {
    pub _texture: RenderedTexture,
    pub view: wgpu::TextureView,
    pub pending: Option<PendingSourceWork>,
}

/// What a source texture's pixels depend on within one export, whatever times it is asked for at.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct PhysicalFrameKey {
    generation: u64,
    source: SourceId,
    pts: MediaTime,
}

impl PhysicalFrameKey {
    pub(crate) const fn source(&self) -> &SourceId {
        &self.source
    }

    pub(crate) const fn pts(&self) -> MediaTime {
        self.pts
    }

    pub(crate) fn new(generation: u64, source: &SourceId, frame: &NativeVideoFrame) -> Self {
        Self {
            generation,
            source: source.clone(),
            pts: frame.pts(),
        }
    }

    fn new_cpu(generation: u64, source: &SourceId, frame: &DecodedVideoFrame) -> Self {
        Self {
            generation,
            source: source.clone(),
            pts: frame.pts,
        }
    }
}

/// Several times can show one picture (a lower-rate or slowed source), sharing its texture and
/// its [`FrameProvider::source_key`].
pub struct InstalledFrame {
    picture: PhysicalFrameKey,
    pub texture: Arc<UploadedTexture>,
}

/// Keyed by source first so a lookup borrows the [`SourceId`]: [`FrameProvider`] asks once per
/// clip per frame, and an owned `(SourceId, MediaTime)` key would copy the ID every time.
pub struct RequestedFrames<T = InstalledFrame> {
    sources: HashMap<SourceId, HashMap<MediaTime, T>>,
}

impl<T> Default for RequestedFrames<T> {
    fn default() -> Self {
        Self {
            sources: HashMap::new(),
        }
    }
}

impl<T> RequestedFrames<T> {
    pub fn get(&self, source: &SourceId, time: MediaTime) -> Option<&T> {
        self.sources.get(source)?.get(&time)
    }

    pub fn contains(&self, source: &SourceId, time: MediaTime) -> bool {
        self.get(source, time).is_some()
    }

    /// Copies the source's ID only when it has no frames yet.
    pub fn insert(&mut self, source: &SourceId, time: MediaTime, frame: T) {
        if let Some(times) = self.sources.get_mut(source) {
            times.insert(time, frame);
        } else {
            self.sources
                .insert(source.clone(), HashMap::from([(time, frame)]));
        }
    }

    pub fn retain_needed(&mut self, needed: &HashSet<(&SourceId, MediaTime)>) {
        self.sources.retain(|source, times| {
            times.retain(|time, _| needed.contains(&(source, *time)));
            !times.is_empty()
        });
    }

    pub fn clear(&mut self) {
        self.sources.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.sources.values().map(HashMap::len).sum()
    }
}

#[derive(Default)]
pub struct FrameInstallMetrics {
    pub duration: Duration,
    pub direct_yuv_frames: u64,
    pub rgba_fallback_frames: u64,
    pub physical_reuses: u64,
    pub hardware_import_frames: u64,
    pub hardware_copy_frames: u64,
    pub source_upload_bytes: u64,
    pub source_gpu_copy_bytes: u64,
    pub native_surface_bytes: u64,
    pub native_surfaces: u32,
    pub surface_budget_stalls: u64,
    /// Hardware frames uploaded from a CPU download because their import failed.
    pub import_fallbacks: u64,
    pub source_download_bytes: u64,
    pub source_download: Duration,
    /// The `duration` above, split by the work that consumed it.
    pub timings: SourceUploadTimings,
    /// Stills held on the GPU after this frame: the ones it shows.
    pub resident_stills: usize,
}

impl FrameInstallMetrics {
    /// Byte counters stay split by path: software planes are an upload, a copied decoder surface
    /// is a GPU copy, and a directly imported surface is neither.
    fn record_upload(
        &mut self,
        upload: NativeUpload,
        frame: &NativeVideoFrame,
        imported: bool,
    ) -> UploadedTexture {
        let hardware = frame.is_hardware() && imported;
        let alpha_bytes = if hardware {
            frame.hardware_alpha_bytes()
        } else {
            0
        };
        let retained_bytes = frame.retained_bytes().saturating_sub(alpha_bytes);
        if upload.surface_budget_stalled {
            self.surface_budget_stalls = self.surface_budget_stalls.saturating_add(1);
        }
        self.timings = self.timings.merged(upload.timings);
        self.direct_yuv_frames = self
            .direct_yuv_frames
            .saturating_add(u64::from(upload.direct_yuv));
        self.rgba_fallback_frames = self
            .rgba_fallback_frames
            .saturating_add(u64::from(!upload.direct_yuv));
        self.hardware_import_frames = self
            .hardware_import_frames
            .saturating_add(u64::from(hardware));
        #[cfg(all(target_os = "windows", feature = "hwdecode"))]
        if hardware {
            self.hardware_copy_frames = self.hardware_copy_frames.saturating_add(1);
            self.source_gpu_copy_bytes = self.source_gpu_copy_bytes.saturating_add(retained_bytes);
        }
        if !hardware {
            self.source_upload_bytes = self.source_upload_bytes.saturating_add(retained_bytes);
        }
        self.source_upload_bytes = self.source_upload_bytes.saturating_add(alpha_bytes);
        upload.texture
    }
}

/// The source textures one frame of a pipelined export reads. Decoder surfaces are imported in
/// place where the platform allows, within the surface budget.
pub struct NativeGpuFrames {
    pub size: RenderSize,
    pub reductions: SourceReductions,
    cache_scope: u64,
    pub color: ColorPolicy,
    generation: Option<u64>,
    pub frames: RequestedFrames,
    following: RequestedFrames<Option<InstalledFrame>>,
    physical_frames: HashMap<PhysicalFrameKey, Arc<UploadedTexture>>,
    /// Only the stills the last frame showed.
    pub images: HashMap<SourceId, UploadedTexture>,
    /// Stills whose picture arrived with a cached frame and was never uploaded. The decode pool
    /// does not resend a still the previous frame showed, so they wait for a rendered frame.
    waiting_images: HashMap<SourceId, Arc<NativeVideoFrame>>,
    /// Off when hardware decode is required.
    pub import_fallback: bool,
    #[cfg(test)]
    fail_imports: bool,
    #[cfg(all(target_os = "linux", feature = "hwdecode"))]
    vulkan: Option<SharedVulkanContext>,
    #[cfg(all(target_os = "macos", feature = "hwdecode"))]
    metal: Option<SharedMetalContext>,
    #[cfg(all(target_os = "windows", feature = "hwdecode"))]
    d3d12: Option<SharedD3D12Context>,
    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwdecode"
    ))]
    surface_budget: SurfaceBudget,
}

impl NativeGpuFrames {
    /// Frames for one request, whose result-cache keys carry `cache_scope`.
    pub fn new(size: RenderSize, cache_scope: u64) -> Self {
        Self {
            size,
            reductions: SourceReductions::default(),
            cache_scope,
            color: alpha2_engine::color_policy(&alpha2_model::ColorPipeline::default()),
            generation: None,
            frames: RequestedFrames::default(),
            following: RequestedFrames::default(),
            physical_frames: HashMap::new(),
            images: HashMap::new(),
            waiting_images: HashMap::new(),
            import_fallback: true,
            #[cfg(test)]
            fail_imports: false,
            #[cfg(all(target_os = "linux", feature = "hwdecode"))]
            vulkan: None,
            #[cfg(all(target_os = "macos", feature = "hwdecode"))]
            metal: None,
            #[cfg(all(target_os = "windows", feature = "hwdecode"))]
            d3d12: None,
            #[cfg(all(
                any(target_os = "linux", target_os = "macos", target_os = "windows"),
                feature = "hwdecode"
            ))]
            surface_budget: SurfaceBudget::new(0, 0),
        }
    }

    #[cfg(all(target_os = "linux", feature = "hwdecode"))]
    pub fn with_vulkan(
        size: RenderSize,
        cache_scope: u64,
        vulkan: Option<SharedVulkanContext>,
    ) -> Self {
        let mut frames = Self::new(size, cache_scope);
        frames.vulkan = vulkan;
        let (max_surfaces, max_bytes) = crate::config::configured_decode_surface_limits();
        frames.surface_budget = SurfaceBudget::new(max_surfaces, max_bytes);
        frames
    }

    #[cfg(all(target_os = "macos", feature = "hwdecode"))]
    pub fn with_metal(
        size: RenderSize,
        cache_scope: u64,
        metal: Option<SharedMetalContext>,
    ) -> Self {
        let mut frames = Self::new(size, cache_scope);
        frames.metal = metal;
        let (max_surfaces, max_bytes) = crate::config::configured_decode_surface_limits();
        frames.surface_budget = SurfaceBudget::new(max_surfaces, max_bytes);
        frames
    }

    #[cfg(all(target_os = "windows", feature = "hwdecode"))]
    pub fn with_d3d12(
        size: RenderSize,
        cache_scope: u64,
        d3d12: Option<SharedD3D12Context>,
    ) -> Self {
        let mut frames = Self::new(size, cache_scope);
        frames.d3d12 = d3d12;
        let (max_surfaces, max_bytes) = crate::config::configured_decode_surface_limits();
        frames.surface_budget = SurfaceBudget::new(max_surfaces, max_bytes);
        frames
    }

    #[cfg(test)]
    pub(crate) fn inject(&mut self, fault: InjectedSurfaceFault) {
        match fault {
            InjectedSurfaceFault::Import => self.fail_imports = true,
            InjectedSurfaceFault::EmptyBudget => {
                #[cfg(all(
                    any(target_os = "linux", target_os = "macos", target_os = "windows"),
                    feature = "hwdecode"
                ))]
                {
                    self.surface_budget = SurfaceBudget::new(0, 0);
                }
            }
        }
    }

    #[cfg(test)]
    fn injected_import_failure(&self, frame: &NativeVideoFrame) -> Result<(), SurfaceError> {
        if self.fail_imports && frame.is_hardware() {
            return Err(SurfaceError::Import(HostPipelineError::new(
                "injected import failure",
            )));
        }
        Ok(())
    }

    fn fit(&self, source: &SourceId) -> SourceFit {
        SourceFit {
            canvas: self.size,
            reduction: self.reductions.of(source),
        }
    }

    fn upload_native(
        &self,
        renderer: &Renderer,
        fit: SourceFit,
        frame: &NativeVideoFrame,
    ) -> Result<NativeUpload, SurfaceError> {
        #[cfg(test)]
        self.injected_import_failure(frame)?;
        #[cfg(all(target_os = "linux", feature = "hwdecode"))]
        {
            upload_native_frame(
                renderer,
                fit,
                self.color,
                frame,
                self.vulkan.as_ref(),
                &self.surface_budget,
            )
        }
        #[cfg(not(all(target_os = "linux", feature = "hwdecode")))]
        #[cfg(not(all(target_os = "macos", feature = "hwdecode")))]
        #[cfg(not(all(target_os = "windows", feature = "hwdecode")))]
        {
            upload_native_frame(renderer, fit, self.color, frame)
        }
        #[cfg(all(target_os = "macos", feature = "hwdecode"))]
        {
            upload_native_frame(
                renderer,
                fit,
                self.color,
                frame,
                self.metal.as_ref(),
                &self.surface_budget,
            )
        }
        #[cfg(all(target_os = "windows", feature = "hwdecode"))]
        {
            upload_native_frame(
                renderer,
                fit,
                self.color,
                frame,
                self.d3d12.as_ref(),
                &self.surface_budget,
            )
        }
    }

    /// An import can fail for reasons unrelated to the stream (a per-frame allocation) while the
    /// pixels are still on the decoder, so a download keeps `auto` hardware decode going. Device
    /// and budget failures still fail the frame ([`SurfaceError::Device`]).
    pub(crate) fn upload_or_download(
        &self,
        renderer: &Renderer,
        fit: SourceFit,
        frame: &NativeVideoFrame,
        metrics: &mut FrameInstallMetrics,
    ) -> Result<(NativeUpload, bool), HostPipelineError> {
        match self.upload_native(renderer, fit, frame) {
            Ok(upload) => Ok((upload, true)),
            Err(SurfaceError::Import(error)) if frame.is_hardware() && self.import_fallback => {
                let download = Instant::now();
                let cpu = frame.to_cpu().map_err(|download| {
                    HostPipelineError::from_error(download).prefix(format!(
                        "{error}; downloading the surface instead also failed"
                    ))
                })?;
                metrics.source_download =
                    metrics.source_download.saturating_add(download.elapsed());
                metrics.source_download_bytes = metrics
                    .source_download_bytes
                    .saturating_add(plane_bytes(&cpu));
                metrics.import_fallbacks = metrics.import_fallbacks.saturating_add(1);
                let upload = self
                    .upload_native(renderer, fit, &NativeVideoFrame::Cpu(cpu))
                    .map_err(SurfaceError::into_error)?;
                Ok((upload, false))
            }
            Err(error) => Err(error.into_error()),
        }
    }

    fn keep_stills(&mut self, stills: &[SourceId]) {
        self.images.retain(|source, _| stills.contains(source));
        self.waiting_images
            .retain(|source, _| stills.contains(source));
    }

    /// Takes a frame set whose frame the render cache already holds, without touching the GPU.
    ///
    /// Nothing is uploaded: an upload is a queue write, and with no render to submit it, its
    /// staging memory would stay allocated while frames keep coming from the cache. A still whose
    /// picture came with this set waits on the CPU for a rendered frame.
    pub fn pass(&mut self, decoded: DecodedFrameSet) {
        self.keep_stills(&decoded.stills);
        for frame in decoded.frames {
            if frame.kind == MediaKind::Image && !self.images.contains_key(&frame.source) {
                self.waiting_images.insert(frame.source, frame.frame);
            }
        }
    }

    pub fn install(
        &mut self,
        renderer: &Renderer,
        decoded: DecodedFrameSet,
    ) -> Result<FrameInstallMetrics, HostPipelineError> {
        let started = Instant::now();
        let mut metrics = FrameInstallMetrics::default();
        let generation = decoded.generation;
        if self.generation != Some(generation) {
            self.generation = Some(generation);
            self.frames.clear();
            self.following.clear();
            self.physical_frames.clear();
        }
        let needed = decoded
            .frames
            .iter()
            .filter(|frame| frame.kind != MediaKind::Image)
            .map(|frame| (&frame.source, frame.requested))
            .collect::<HashSet<_>>();
        let mut physical_needed = decoded
            .frames
            .iter()
            .filter(|frame| frame.kind != MediaKind::Image)
            .map(|frame| PhysicalFrameKey::new(generation, &frame.source, &frame.frame))
            .collect::<HashSet<_>>();
        physical_needed.extend(following_pictures(generation, &decoded.frames));
        self.frames.retain_needed(&needed);
        if !self.following.is_empty() {
            self.following.retain_needed(&needed);
        }
        self.physical_frames
            .retain(|key, _| physical_needed.contains(key));
        self.keep_stills(&decoded.stills);
        let DecodedFrameSet {
            index,
            frames,
            stills,
            ..
        } = decoded;
        for decoded in frames {
            if decoded.kind == MediaKind::Image {
                self.waiting_images.remove(&decoded.source);
                if self.images.contains_key(&decoded.source) {
                    continue;
                }
                let fit = self.fit(&decoded.source);
                let (upload, imported) =
                    self.upload_or_download(renderer, fit, &decoded.frame, &mut metrics)?;
                let uploaded = metrics.record_upload(upload, &decoded.frame, imported);
                self.images.insert(decoded.source, uploaded);
            } else {
                self.install_video(renderer, generation, &decoded, &mut metrics)?;
                if let Some(following) = &decoded.following {
                    self.install_following(
                        renderer,
                        generation,
                        &decoded,
                        following,
                        &mut metrics,
                    )?;
                }
            }
        }
        for (source, frame) in std::mem::take(&mut self.waiting_images) {
            let (upload, imported) =
                self.upload_or_download(renderer, self.fit(&source), &frame, &mut metrics)?;
            let uploaded = metrics.record_upload(upload, &frame, imported);
            self.images.insert(source, uploaded);
        }
        if let Some(missing) = stills
            .iter()
            .find(|source| !self.images.contains_key(*source))
        {
            return Err(HostPipelineError::internal(format!(
                "still {} reached frame {index} without its picture",
                missing.as_str(),
            )));
        }
        metrics.resident_stills = self.images.len();
        metrics.duration = started.elapsed();
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        {
            let usage = self.surface_budget.usage();
            metrics.native_surface_bytes = usage.bytes;
            metrics.native_surfaces = usage.surfaces;
        }
        Ok(metrics)
    }

    /// Shares the picture's texture when another time already shows it.
    fn install_video(
        &mut self,
        renderer: &Renderer,
        generation: u64,
        decoded: &DecodedSourceFrame,
        metrics: &mut FrameInstallMetrics,
    ) -> Result<(), HostPipelineError> {
        if self.frames.contains(&decoded.source, decoded.requested) {
            return Ok(());
        }
        let picture = PhysicalFrameKey::new(generation, &decoded.source, &decoded.frame);
        let texture = self.picture_texture(renderer, &picture, &decoded.frame, metrics)?;
        self.frames.insert(
            &decoded.source,
            decoded.requested,
            InstalledFrame { picture, texture },
        );
        Ok(())
    }

    fn picture_texture(
        &mut self,
        renderer: &Renderer,
        picture: &PhysicalFrameKey,
        frame: &NativeVideoFrame,
        metrics: &mut FrameInstallMetrics,
    ) -> Result<Arc<UploadedTexture>, HostPipelineError> {
        if let Some(uploaded) = self.physical_frames.get(picture) {
            metrics.physical_reuses = metrics.physical_reuses.saturating_add(1);
            return Ok(Arc::clone(uploaded));
        }
        let (upload, imported) =
            self.upload_or_download(renderer, self.fit(&picture.source), frame, metrics)?;
        let uploaded = Arc::new(metrics.record_upload(upload, frame, imported));
        self.physical_frames
            .insert(picture.clone(), Arc::clone(&uploaded));
        Ok(uploaded)
    }

    fn install_following(
        &mut self,
        renderer: &Renderer,
        generation: u64,
        decoded: &DecodedSourceFrame,
        following: &DecodedFollowing,
        metrics: &mut FrameInstallMetrics,
    ) -> Result<(), HostPipelineError> {
        if self.following.contains(&decoded.source, decoded.requested) {
            return Ok(());
        }
        let installed = match following {
            DecodedFollowing::Last => None,
            DecodedFollowing::Frame(frame) => {
                let picture = PhysicalFrameKey::new(generation, &decoded.source, frame);
                let texture = self.picture_texture(renderer, &picture, frame, metrics)?;
                Some(InstalledFrame { picture, texture })
            }
        };
        self.following
            .insert(&decoded.source, decoded.requested, installed);
        Ok(())
    }
}

pub(crate) fn following_pictures(
    generation: u64,
    frames: &[DecodedSourceFrame],
) -> impl Iterator<Item = PhysicalFrameKey> + '_ {
    frames
        .iter()
        .filter_map(move |frame| match &frame.following {
            Some(DecodedFollowing::Frame(following)) => {
                Some(PhysicalFrameKey::new(generation, &frame.source, following))
            }
            _ => None,
        })
}

fn installed_following<'a>(
    cache_scope: u64,
    source: &SourceId,
    presented: Option<&InstalledFrame>,
    following: Option<&'a Option<InstalledFrame>>,
) -> Following<'a> {
    let Some(presented) = presented else {
        return Following::Last;
    };
    match following {
        None => Following::Pending,
        Some(None) => Following::Last,
        Some(Some(frame)) => Following::Frame(FollowingFrame {
            view: SourceView::from_wgpu(&frame.texture.view),
            key: export_source_key(cache_scope, source, Some(&frame.picture), false),
            pending: frame.texture.pending.as_ref(),
            presented_at: presented.picture.pts,
            at: frame.picture.pts,
        }),
    }
}

impl FrameProvider for NativeGpuFrames {
    fn texture_for(&self, source: &SourceId, time: MediaTime) -> Option<SourceView<'_>> {
        self.frames
            .get(source, time)
            .map(|frame| SourceView::from_wgpu(&frame.texture.view))
            .or_else(|| {
                self.images
                    .get(source)
                    .map(|texture| SourceView::from_wgpu(&texture.view))
            })
    }

    fn source_key(&self, source: &SourceId, time: MediaTime) -> Option<RenderCacheKey> {
        export_source_key(
            self.cache_scope,
            source,
            self.frames.get(source, time).map(|frame| &frame.picture),
            self.images.contains_key(source),
        )
    }

    fn pending_source_work(
        &self,
        source: &SourceId,
        time: MediaTime,
    ) -> Option<&PendingSourceWork> {
        self.frames
            .get(source, time)
            .and_then(|frame| frame.texture.pending.as_ref())
            .or_else(|| {
                self.images
                    .get(source)
                    .and_then(|texture| texture.pending.as_ref())
            })
    }

    fn following_for(&self, source: &SourceId, time: MediaTime) -> Following<'_> {
        installed_following(
            self.cache_scope,
            source,
            self.frames.get(source, time),
            self.following.get(source, time),
        )
    }
}

#[derive(Default)]
pub struct SourceSupplyMetrics {
    pub decode: Duration,
    pub convert_upload: Duration,
    pub direct_yuv_frames: u64,
    pub rgba_fallback_frames: u64,
    pub physical_reuses: u64,
    /// This supply opens software decoders only.
    pub software_decoded_frames: u64,
}

/// The comparison path's frame supply, decoded synchronously with software decoders.
pub struct NativeFrames {
    pub size: RenderSize,
    pub reductions: SourceReductions,
    cache_scope: u64,
    pub providers: std::sync::Arc<alpha2_host_pipeline::providers::ProviderMedia>,
    pub color: ColorPolicy,
    pub paths: HashMap<SourceId, alpha2_host_media::remote::SourceLocation>,
    pub kinds: HashMap<SourceId, MediaKind>,
    pub declared_colors: HashMap<SourceId, alpha2_media::ColorMetadata>,
    pub decoders: HashMap<DecodeCursorKey, NativeDecoder>,
    pub decoded: HashMap<DecodeCursorKey, DecodedPosition>,
    pub frames: RequestedFrames,
    following: RequestedFrames<Option<InstalledFrame>>,
    physical_frames: HashMap<PhysicalFrameKey, Arc<UploadedTexture>>,
    pub images: HashMap<SourceId, UploadedTexture>,
    still_shapes: HashMap<SourceId, OpaqueSource>,
    /// Index of the frame being supplied, which the provider sources' budget keeps open.
    supplied: u64,
    decoding: std::sync::Arc<crate::recovery::ExportDecoding>,
    cancel: CancelToken,
}

fn decoded_shape(frame: &DecodedVideoFrame) -> OpaqueSource {
    alpha2_host_pipeline::export::shown_shape(
        (frame.visible_rect.width, frame.visible_rect.height),
        frame.orientation,
        frame.sample_aspect_ratio,
    )
}

pub(crate) fn declared_video_colors(
    project: &Project,
) -> HashMap<SourceId, alpha2_media::ColorMetadata> {
    project
        .sources
        .iter()
        .filter_map(|source| Some((source.id.clone(), source.declared_video_color()?)))
        .collect()
}

impl NativeFrames {
    pub fn new(
        size: RenderSize,
        cache_scope: u64,
        project: &Project,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        decoding: std::sync::Arc<crate::recovery::ExportDecoding>,
        cancel: CancelToken,
    ) -> Result<Self, HostPipelineError> {
        let mut paths = HashMap::new();
        let mut kinds = HashMap::new();
        for source in project
            .used_sources()
            .into_iter()
            .filter(|source| source.is_host_supplied())
        {
            kinds.insert(source.id.clone(), source.kind);
            if source.provider.is_some() {
                continue;
            }
            let path = assets.get(source.id.as_str()).ok_or_else(|| {
                HostPipelineError::missing_input(format!(
                    "missing uploaded asset {}",
                    source.id.as_str()
                ))
            })?;
            paths.insert(source.id.clone(), path.clone());
        }
        Ok(Self {
            size,
            reductions: SourceReductions::default(),
            cache_scope,
            providers: alpha2_host_pipeline::providers::ProviderMedia::none(),
            color: alpha2_engine::color_policy(&project.settings.color),
            paths,
            kinds,
            declared_colors: declared_video_colors(project),
            decoders: HashMap::new(),
            decoded: HashMap::new(),
            frames: RequestedFrames::default(),
            following: RequestedFrames::default(),
            physical_frames: HashMap::new(),
            images: HashMap::new(),
            still_shapes: HashMap::new(),
            supplied: 0,
            decoding,
            cancel,
        })
    }

    fn fit(&self, source: &SourceId) -> SourceFit {
        SourceFit {
            canvas: self.size,
            reduction: self.reductions.of(source),
        }
    }

    /// `needs` comes from [`alpha2_eval::frame_needs`], so generators and composition sources ask
    /// for nothing and each composition media step reads through its own cursor.
    pub fn supply(
        &mut self,
        renderer: &Renderer,
        needs: &[alpha2_eval::FrameNeed],
    ) -> Result<SourceSupplyMetrics, HostPipelineError> {
        let mut metrics = SourceSupplyMetrics::default();
        self.supplied += 1;
        // Keep only this frame's requests so long exports do not retain a texture per frame.
        let needed = needs
            .iter()
            .map(|need| (&need.source_id, need.media_time))
            .collect::<HashSet<_>>();
        self.frames.retain_needed(&needed);
        if !self.following.is_empty() {
            self.following.retain_needed(&needed);
        }
        let shown = needs
            .iter()
            .map(|need| &need.source_id)
            .collect::<HashSet<_>>();
        self.images.retain(|source, _| shown.contains(source));
        let active_cursors = needs.iter().map(decode_cursor_key).collect::<HashSet<_>>();
        self.decoders
            .retain(|cursor, _| active_cursors.contains(cursor));
        self.decoded
            .retain(|cursor, _| active_cursors.contains(cursor));
        for need in needs {
            if self.texture_for(&need.source_id, need.media_time).is_none() {
                self.supply_need(
                    renderer,
                    decode_cursor_key(need),
                    need.media_time,
                    &mut metrics,
                )?;
            }
            if need.following && !self.following.contains(&need.source_id, need.media_time) {
                self.supply_following(renderer, need, &mut metrics)?;
            }
        }
        let mut physical_needed = self
            .decoded
            .iter()
            .map(|((source, _, _), position)| PhysicalFrameKey::new_cpu(0, source, &position.frame))
            .collect::<HashSet<_>>();
        physical_needed.extend(
            self.decoded
                .iter()
                .filter_map(|((source, _, _), position)| {
                    let following = position.following.as_ref()?;
                    Some(PhysicalFrameKey::new_cpu(0, source, following))
                }),
        );
        self.physical_frames
            .retain(|key, _| physical_needed.contains(key));
        Ok(metrics)
    }

    pub(crate) fn refuted_cover(
        &self,
        needs: &[alpha2_eval::FrameNeed],
        canvas: (u32, u32),
    ) -> Option<SourceId> {
        let cover = needs.iter().find(|need| need.covers)?;
        self.decoded
            .iter()
            .find(|(cursor, position)| {
                cursor.0 == cover.source_id && position.requested == cover.media_time
            })
            .map(|(_, position)| decoded_shape(&position.frame))
            .or_else(|| self.still_shapes.get(&cover.source_id).copied())
            .filter(|shape| !shape.fills(canvas))
            .map(|_| cover.source_id.clone())
    }

    fn supply_following(
        &mut self,
        renderer: &Renderer,
        need: &alpha2_eval::FrameNeed,
        metrics: &mut SourceSupplyMetrics,
    ) -> Result<(), HostPipelineError> {
        let cursor = decode_cursor_key(need);
        let frame = if self.providers.supplies(&need.source_id) {
            let shown = self
                .providers
                .frame(&cursor, need.media_time, self.supplied, &self.cancel)
                .map_err(crate::providers::provider_error)?;
            self.providers
                .following_watched(
                    &cursor,
                    &shown,
                    self.supplied,
                    &self.cancel,
                    None::<&alpha2_host_pipeline::providers::Unwatched>,
                )
                .map_err(crate::providers::provider_error)?
                .map(Arc::new)
        } else if let (Some(decoder), Some(position)) = (
            self.decoders.get_mut(&cursor),
            self.decoded
                .get_mut(&cursor)
                .filter(|position| position.requested == need.media_time),
        ) {
            if position.following.is_none()
                && decoder
                    .peek_video_pts(&self.cancel)
                    .map_err(HostPipelineError::from_error)?
                    .is_some()
                && let DecodeEvent::Video(frame) = decoder
                    .decode_next(&self.cancel)
                    .map_err(HostPipelineError::from_error)?
            {
                metrics.software_decoded_frames = metrics.software_decoded_frames.saturating_add(1);
                position.following = Some(Arc::new(frame));
            }
            position.following.clone()
        } else {
            None
        };
        let installed = match frame {
            None => None,
            Some(frame) => {
                let picture = PhysicalFrameKey::new_cpu(0, &need.source_id, &frame);
                let texture = if let Some(uploaded) = self.physical_frames.get(&picture) {
                    metrics.physical_reuses = metrics.physical_reuses.saturating_add(1);
                    Arc::clone(uploaded)
                } else {
                    let upload =
                        upload_frame(renderer, self.fit(&need.source_id), self.color, &frame)?;
                    metrics.direct_yuv_frames = metrics
                        .direct_yuv_frames
                        .saturating_add(u64::from(upload.direct_yuv));
                    metrics.rgba_fallback_frames = metrics
                        .rgba_fallback_frames
                        .saturating_add(u64::from(!upload.direct_yuv));
                    let uploaded = Arc::new(upload.texture);
                    self.physical_frames
                        .insert(picture.clone(), Arc::clone(&uploaded));
                    uploaded
                };
                Some(InstalledFrame { picture, texture })
            }
        };
        self.following
            .insert(&need.source_id, need.media_time, installed);
        Ok(())
    }

    pub fn supply_need(
        &mut self,
        renderer: &Renderer,
        cursor: DecodeCursorKey,
        requested: MediaTime,
        metrics: &mut SourceSupplyMetrics,
    ) -> Result<(), HostPipelineError> {
        let source = cursor.0.clone();
        let kind =
            self.kinds.get(&source).copied().ok_or_else(|| {
                HostPipelineError::new(format!("unknown source {}", source.as_str()))
            })?;
        if self.providers.supplies(&source) {
            return self.supply_provided(renderer, &cursor, kind, requested, metrics);
        }
        if !self.decoders.contains_key(&cursor) {
            let path = self.paths.get(&source).ok_or_else(|| {
                HostPipelineError::missing_input(format!(
                    "missing source path for {}",
                    source.as_str()
                ))
            })?;
            let decode_started = Instant::now();
            let mut decoder = NativeDecoder::open(path).map_err(HostPipelineError::from_error)?;
            decoder.declare_color(self.declared_colors.get(&source).copied());
            self.decoders.insert(
                cursor.clone(),
                crate::recovery::video(decoder, &source, path, &self.decoding),
            );
            metrics.decode = metrics.decode.saturating_add(decode_started.elapsed());
        }
        if kind == MediaKind::Image {
            return self.supply_image(renderer, &cursor, metrics);
        }
        self.supply_video(renderer, cursor, requested, metrics)
    }

    fn supply_provided(
        &mut self,
        renderer: &Renderer,
        cursor: &DecodeCursorKey,
        kind: MediaKind,
        requested: MediaTime,
        metrics: &mut SourceSupplyMetrics,
    ) -> Result<(), HostPipelineError> {
        let source = cursor.0.clone();
        if kind == MediaKind::Image && self.images.contains_key(&source) {
            return Ok(());
        }
        let decode_started = Instant::now();
        let frame = Arc::new(
            self.providers
                .frame(cursor, requested, self.supplied, &self.cancel)
                .map_err(crate::providers::provider_error)?,
        );
        metrics.decode = metrics.decode.saturating_add(decode_started.elapsed());
        let mut upload = |frames: &Self| {
            let upload_started = Instant::now();
            let upload = upload_frame(renderer, frames.fit(&source), frames.color, &frame)?;
            metrics.convert_upload = metrics
                .convert_upload
                .saturating_add(upload_started.elapsed());
            metrics.rgba_fallback_frames = metrics.rgba_fallback_frames.saturating_add(1);
            Ok::<_, HostPipelineError>(upload.texture)
        };
        if kind == MediaKind::Image {
            let texture = upload(self)?;
            self.images.insert(source, texture);
            return Ok(());
        }
        let physical_key = PhysicalFrameKey::new_cpu(0, &source, &frame);
        let uploaded = if let Some(uploaded) = self.physical_frames.get(&physical_key) {
            metrics.physical_reuses = metrics.physical_reuses.saturating_add(1);
            Arc::clone(uploaded)
        } else {
            let uploaded = Arc::new(upload(self)?);
            self.physical_frames
                .insert(physical_key.clone(), Arc::clone(&uploaded));
            uploaded
        };
        self.frames.insert(
            &source,
            requested,
            InstalledFrame {
                picture: physical_key,
                texture: uploaded,
            },
        );
        Ok(())
    }

    pub fn supply_image(
        &mut self,
        renderer: &Renderer,
        cursor: &DecodeCursorKey,
        metrics: &mut SourceSupplyMetrics,
    ) -> Result<(), HostPipelineError> {
        let source = cursor.0.clone();
        let decoder = self
            .decoders
            .get_mut(cursor)
            .ok_or_else(|| HostPipelineError::new("decoder disappeared"))?;
        let decode_started = Instant::now();
        let DecodeEvent::Video(frame) = decoder
            .decode_next(&self.cancel)
            .map_err(HostPipelineError::from_error)?
        else {
            return Err(HostPipelineError::new(format!(
                "image source {} did not decode a frame",
                source.as_str()
            )));
        };
        metrics.decode = metrics.decode.saturating_add(decode_started.elapsed());
        let upload_started = Instant::now();
        let upload = upload_frame(renderer, self.fit(&source), self.color, &frame)?;
        let (uploaded, direct_yuv) = (upload.texture, upload.direct_yuv);
        metrics.direct_yuv_frames = metrics
            .direct_yuv_frames
            .saturating_add(u64::from(direct_yuv));
        metrics.rgba_fallback_frames = metrics
            .rgba_fallback_frames
            .saturating_add(u64::from(!direct_yuv));
        metrics.convert_upload = metrics
            .convert_upload
            .saturating_add(upload_started.elapsed());
        self.still_shapes
            .insert(source.clone(), decoded_shape(&frame));
        self.images.insert(source, uploaded);
        Ok(())
    }

    /// Seeks unless the time follows on from the cursor's last one.
    pub fn supply_video(
        &mut self,
        renderer: &Renderer,
        cursor: DecodeCursorKey,
        requested: MediaTime,
        metrics: &mut SourceSupplyMetrics,
    ) -> Result<(), HostPipelineError> {
        let decode_started = Instant::now();
        let source = cursor.0.clone();
        let decoder = self
            .decoders
            .get_mut(&cursor)
            .ok_or_else(|| HostPipelineError::new("decoder disappeared"))?;
        let previous = self.decoded.remove(&cursor);
        let goes_on = |position: MediaTime| {
            route(position, requested, decoder.refill(), || {
                decoder.keyframe_before(requested)
            }) == Route::DecodeOn
        };
        let mut position = if let Some(position) = previous.filter(|item| goes_on(item.requested)) {
            position
        } else {
            let result = decoder
                .seek(
                    DecodeRequest {
                        source: source.clone(),
                        time: requested,
                        kind: DecodeRequestKind::Seek,
                        generation: 0,
                    },
                    &self.cancel,
                )
                .map_err(HostPipelineError::from_error)?;
            let DecodeEvent::Video(frame) = result.event else {
                return Err(HostPipelineError::new(format!(
                    "video source {} did not decode a frame",
                    source.as_str()
                )));
            };
            metrics.software_decoded_frames = metrics.software_decoded_frames.saturating_add(1);
            DecodedPosition {
                requested,
                frame: Arc::new(frame),
                following: None,
            }
        };
        // As the pipelined decode resolves it: the last frame at or before the deadline.
        let deadline = decoder.presentation_deadline(requested);
        if let Some(kept) = position.following.take_if(|kept| kept.pts <= deadline) {
            position.frame = kept;
        }
        while position.following.is_none()
            && decoder
                .peek_video_pts(&self.cancel)
                .map_err(HostPipelineError::from_error)?
                .is_some_and(|pts| pts <= deadline)
        {
            match decoder
                .decode_next(&self.cancel)
                .map_err(HostPipelineError::from_error)?
            {
                DecodeEvent::Video(frame) => {
                    metrics.software_decoded_frames =
                        metrics.software_decoded_frames.saturating_add(1);
                    position.frame = Arc::new(frame);
                }
                event => {
                    return Err(HostPipelineError::new(format!(
                        "video source {} returned {event:?} for a peeked frame",
                        source.as_str()
                    )));
                }
            }
        }
        position.requested = requested;
        metrics.decode = metrics.decode.saturating_add(decode_started.elapsed());
        let physical_key = PhysicalFrameKey::new_cpu(0, &source, &position.frame);
        let uploaded = if let Some(uploaded) = self.physical_frames.get(&physical_key) {
            metrics.physical_reuses = metrics.physical_reuses.saturating_add(1);
            Arc::clone(uploaded)
        } else {
            let upload_started = Instant::now();
            let upload = upload_frame(renderer, self.fit(&source), self.color, &position.frame)?;
            let (uploaded, direct_yuv) = (upload.texture, upload.direct_yuv);
            metrics.convert_upload = metrics
                .convert_upload
                .saturating_add(upload_started.elapsed());
            metrics.direct_yuv_frames = metrics
                .direct_yuv_frames
                .saturating_add(u64::from(direct_yuv));
            metrics.rgba_fallback_frames = metrics
                .rgba_fallback_frames
                .saturating_add(u64::from(!direct_yuv));
            let uploaded = Arc::new(uploaded);
            self.physical_frames
                .insert(physical_key.clone(), Arc::clone(&uploaded));
            uploaded
        };
        self.decoded.insert(cursor, position);
        self.frames.insert(
            &source,
            requested,
            InstalledFrame {
                picture: physical_key,
                texture: uploaded,
            },
        );
        Ok(())
    }
}

pub struct DecodedPosition {
    pub requested: MediaTime,
    pub frame: Arc<DecodedVideoFrame>,
    /// As [`crate::decode::ExportDecodedPosition::following`].
    pub following: Option<Arc<DecodedVideoFrame>>,
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn gpu_plane_format(layout: alpha2_native_gpu::NativePlaneLayout) -> alpha2_media::YuvFormat {
    match layout {
        alpha2_native_gpu::NativePlaneLayout::I420 => alpha2_media::YuvFormat::I420,
        alpha2_native_gpu::NativePlaneLayout::Nv12 => alpha2_media::YuvFormat::NV12,
        alpha2_native_gpu::NativePlaneLayout::P010 => alpha2_media::YuvFormat::P010,
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn imported_plane_format(
    layout: alpha2_native_gpu::NativePlaneLayout,
    alpha: Option<&alpha2_media::Plane>,
) -> alpha2_media::YuvFormat {
    let format = gpu_plane_format(layout);
    if alpha.is_some() {
        format.with_alpha()
    } else {
        format
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn cpu_alpha_plane(
    alpha: Option<&alpha2_media::Plane>,
) -> Result<Option<alpha2_render::CpuAlphaPlane<'_>>, HostPipelineError> {
    alpha
        .map(|plane| {
            Ok(alpha2_render::CpuAlphaPlane {
                plane: SourcePlane {
                    bytes: &plane.bytes,
                    stride: plane.stride,
                },
                size: RenderSize::new(plane.width, plane.height)
                    .map_err(HostPipelineError::from_error)?,
            })
        })
        .transpose()
}

/// Running out of budget is backpressure: surfaces handed to the GPU are released when their
/// submission completes, so waiting and retrying keeps going. A budget too small for one frame's
/// surfaces, or a reclaim the device did not complete in time, is [`SurfaceError::Device`].
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn reserve_surface(
    renderer: &Renderer,
    budget: &SurfaceBudget,
    bytes: u64,
) -> Result<(SurfaceReservation, bool, Duration), SurfaceError> {
    if let Ok(reservation) = budget.try_reserve(bytes) {
        return Ok((reservation, false, Duration::ZERO));
    }
    let waited = Instant::now();
    let _ = renderer
        .reclaim_external_leases()
        .map_err(|error| SurfaceError::Device(HostPipelineError::from_error(error)))?;
    let reclaimed = budget.try_reserve(bytes).map_err(|_| {
        let usage = budget.usage();
        SurfaceError::Device(HostPipelineError::new(format!(
            "the decoder surface budget cannot hold this frame: {bytes} more bytes are needed \
             while {} surfaces and {} bytes are retained by work in flight. Raise \
             ALPHA2_DECODE_SURFACES or ALPHA2_DECODE_SURFACE_BYTES, or decode with \
             --video-decode software.",
            usage.surfaces, usage.bytes
        )))
    })?;
    Ok((reclaimed, true, waited.elapsed()))
}

/// A CPU frame is uploaded, a hardware one imported (copied on D3D12) within `surface_budget`.
///
/// # Errors
/// An HDR frame the color policy refuses, a surface from another device, or a failed import
/// ([`SurfaceError::Import`]) or device wait ([`SurfaceError::Device`]).
#[allow(clippy::too_many_lines)]
pub fn upload_native_frame(
    renderer: &Renderer,
    fit: SourceFit,
    color: ColorPolicy,
    frame: &NativeVideoFrame,
    #[cfg(all(target_os = "linux", feature = "hwdecode"))] vulkan: Option<&SharedVulkanContext>,
    #[cfg(all(target_os = "linux", feature = "hwdecode"))] surface_budget: &SurfaceBudget,
    #[cfg(all(target_os = "macos", feature = "hwdecode"))] metal: Option<&SharedMetalContext>,
    #[cfg(all(target_os = "macos", feature = "hwdecode"))] surface_budget: &SurfaceBudget,
    #[cfg(all(target_os = "windows", feature = "hwdecode"))] d3d12: Option<&SharedD3D12Context>,
    #[cfg(all(target_os = "windows", feature = "hwdecode"))] surface_budget: &SurfaceBudget,
) -> Result<NativeUpload, SurfaceError> {
    let frame_color = match frame {
        NativeVideoFrame::Cpu(frame) => frame.color,
        NativeVideoFrame::Hardware { metadata, .. } => metadata.color,
    };
    refuse_hdr(color, frame_color)?;
    match frame {
        NativeVideoFrame::Cpu(frame) => Ok(upload_frame(renderer, fit, color, frame)?),
        NativeVideoFrame::Hardware {
            metadata,
            surface,
            alpha,
        } => {
            #[cfg(all(target_os = "linux", feature = "hwdecode"))]
            {
                let context = vulkan.ok_or("hardware frame has no shared Vulkan context")?;
                let lease = Arc::clone(surface)
                    .into_any()
                    .downcast::<VulkanFrameLease>()
                    .map_err(|_| "hardware frame is not an FFmpeg Vulkan surface")?;
                // Reserve before frame/queue acquire so pressure cannot leave a decoder surface
                // locked while waiting for budget.
                let (reservation, stalled, surface_budget_wait) =
                    reserve_surface(renderer, surface_budget, surface.retained_bytes())?;
                let import_started = Instant::now();
                let imported = context
                    .import_surface(lease)
                    .map_err(HostPipelineError::from_error)?;
                // Normalize against the imported image's own extent so the shader cannot disagree
                // with the texture it samples.
                let coded = RenderSize::new(imported.coded_size[0], imported.coded_size[1])
                    .map_err(HostPipelineError::from_error)?;
                let presentation = fit.stored(SourcePresentation {
                    output_size: fit.canvas,
                    canvas: fit.canvas,
                    visible_rect: metadata.visible_rect,
                    orientation: metadata.orientation,
                    sample_aspect_ratio: (
                        metadata.sample_aspect_ratio.num,
                        metadata.sample_aspect_ratio.den,
                    ),
                    chroma_siting: metadata.chroma_location,
                });
                let external: Arc<dyn ExternalTextureLease> = Arc::new(HostVulkanLease {
                    import: Arc::clone(&imported.lease),
                    _reservation: reservation,
                });
                let (prepared, diagnostics) = renderer
                    .prepare_gpu_yuv_presented(
                        GpuVideoPlanes {
                            y: &imported.y,
                            chroma: &imported.uv,
                            v: None,
                            format: imported_plane_format(imported.layout, alpha.as_ref()),
                            size: coded,
                            alpha: 1.0,
                            color: metadata.color,
                        },
                        presentation,
                        color,
                        external,
                        cpu_alpha_plane(alpha.as_ref())?,
                    )
                    .map_err(HostPipelineError::from_error)?;
                if diagnostics
                    .iter()
                    .any(|item| matches!(item, alpha2_render::ColorDiagnostic::UnsupportedHdr))
                {
                    return Err("the project skips HDR sources".into());
                }
                let (presented, pending) = prepared.into_parts();
                let view = presented.view().clone();
                Ok(NativeUpload {
                    texture: UploadedTexture {
                        view,
                        pending,
                        _texture: presented,
                    },
                    direct_yuv: true,
                    surface_budget_stalled: stalled,
                    timings: SourceUploadTimings {
                        cpu_plane_upload: Duration::ZERO,
                        gpu_import: import_started.elapsed(),
                        surface_budget_wait,
                    },
                })
            }
            #[cfg(not(all(target_os = "linux", feature = "hwdecode")))]
            #[cfg(not(all(target_os = "macos", feature = "hwdecode")))]
            #[cfg(not(all(target_os = "windows", feature = "hwdecode")))]
            {
                let _ = (metadata, surface, alpha);
                Err("hardware frame import is unavailable".into())
            }
            #[cfg(all(target_os = "macos", feature = "hwdecode"))]
            {
                let context = metal.ok_or("hardware frame has no shared Metal context")?;
                if metadata.device_identity != context.identity().device {
                    return Err("VideoToolbox frame belongs to another Metal device".into());
                }
                let lease = Arc::clone(surface)
                    .into_any()
                    .downcast::<VideoToolboxFrameLease>()
                    .map_err(|_| "hardware frame is not a VideoToolbox surface")?;
                let (reservation, stalled, surface_budget_wait) =
                    reserve_surface(renderer, surface_budget, surface.retained_bytes())?;
                let import_started = Instant::now();
                let imported = context
                    .import_surface(lease)
                    .map_err(HostPipelineError::from_error)?;
                let surface_color =
                    videotoolbox_color(metadata.color, metadata.color_declared, &imported);
                // Normalize against the imported image's own extent so the shader cannot disagree
                // with the texture it samples.
                let coded = RenderSize::new(imported.coded_size[0], imported.coded_size[1])
                    .map_err(HostPipelineError::from_error)?;
                let presentation = native_presentation(fit, metadata, imported.visible_rect);
                let external: Arc<dyn ExternalTextureLease> = Arc::new(HostMetalLease {
                    import: Arc::clone(&imported.lease),
                    _reservation: reservation,
                });
                let (prepared, diagnostics) = renderer
                    .prepare_gpu_yuv_presented(
                        GpuVideoPlanes {
                            y: &imported.y,
                            chroma: &imported.uv,
                            v: None,
                            format: imported_plane_format(imported.layout, alpha.as_ref()),
                            size: coded,
                            alpha: 1.0,
                            color: Some(surface_color),
                        },
                        presentation,
                        color,
                        external,
                        cpu_alpha_plane(alpha.as_ref())?,
                    )
                    .map_err(HostPipelineError::from_error)?;
                if diagnostics
                    .iter()
                    .any(|item| matches!(item, alpha2_render::ColorDiagnostic::UnsupportedHdr))
                {
                    return Err("the project skips HDR sources".into());
                }
                let (presented, pending) = prepared.into_parts();
                let view = presented.view().clone();
                Ok(NativeUpload {
                    texture: UploadedTexture {
                        view,
                        pending,
                        _texture: presented,
                    },
                    direct_yuv: true,
                    surface_budget_stalled: stalled,
                    timings: SourceUploadTimings {
                        cpu_plane_upload: Duration::ZERO,
                        gpu_import: import_started.elapsed(),
                        surface_budget_wait,
                    },
                })
            }
            #[cfg(all(target_os = "windows", feature = "hwdecode"))]
            {
                let context = d3d12.ok_or("hardware frame has no shared D3D12 context")?;
                if metadata.device_identity != context.identity().device {
                    return Err("D3D12VA frame belongs to another D3D12 device".into());
                }
                let lease = Arc::clone(surface)
                    .into_any()
                    .downcast::<D3D12FrameLease>()
                    .map_err(|_| "hardware frame is not a D3D12VA surface")?;
                let (reservation, stalled, surface_budget_wait) = reserve_surface(
                    renderer,
                    surface_budget,
                    surface
                        .retained_bytes()
                        .saturating_mul(crate::surface_plan::SURFACE_HOLDINGS),
                )?;
                let import_started = Instant::now();
                let imported = context
                    .copy_surface(lease)
                    .map_err(HostPipelineError::from_error)?;
                let coded = RenderSize::new(imported.width, imported.height)
                    .map_err(HostPipelineError::from_error)?;
                let presentation = native_presentation(
                    fit,
                    metadata,
                    [
                        metadata.visible_rect.x,
                        metadata.visible_rect.y,
                        metadata.visible_rect.width,
                        metadata.visible_rect.height,
                    ],
                );
                let external: Arc<dyn ExternalTextureLease> = Arc::new(HostD3D12Lease {
                    import: Arc::clone(&imported.lease),
                    _reservation: reservation,
                });
                let (prepared, diagnostics) = renderer
                    .prepare_gpu_yuv_presented(
                        GpuVideoPlanes {
                            y: &imported.y,
                            chroma: &imported.uv,
                            v: None,
                            format: imported_plane_format(imported.layout, alpha.as_ref()),
                            size: coded,
                            alpha: 1.0,
                            color: metadata.color,
                        },
                        presentation,
                        color,
                        external,
                        cpu_alpha_plane(alpha.as_ref())?,
                    )
                    .map_err(HostPipelineError::from_error)?;
                if diagnostics
                    .iter()
                    .any(|item| matches!(item, alpha2_render::ColorDiagnostic::UnsupportedHdr))
                {
                    return Err("the project skips HDR sources".into());
                }
                let (presented, pending) = prepared.into_parts();
                let view = presented.view().clone();
                Ok(NativeUpload {
                    texture: UploadedTexture {
                        view,
                        pending,
                        _texture: presented,
                    },
                    direct_yuv: true,
                    surface_budget_stalled: stalled,
                    timings: SourceUploadTimings {
                        cpu_plane_upload: Duration::ZERO,
                        gpu_import: import_started.elapsed(),
                        surface_budget_wait,
                    },
                })
            }
        }
    }
}

#[cfg(all(any(target_os = "macos", target_os = "windows"), feature = "hwdecode"))]
fn native_presentation(
    fit: SourceFit,
    metadata: &alpha2_native::NativeVideoFrameMetadata,
    visible_rect: [u32; 4],
) -> SourcePresentation {
    fit.stored(SourcePresentation {
        output_size: fit.canvas,
        canvas: fit.canvas,
        visible_rect: alpha2_media::Rect {
            x: visible_rect[0],
            y: visible_rect[1],
            width: visible_rect[2],
            height: visible_rect[3],
        },
        orientation: metadata.orientation,
        sample_aspect_ratio: (
            metadata.sample_aspect_ratio.num,
            metadata.sample_aspect_ratio.den,
        ),
        chroma_siting: metadata.chroma_location,
    })
}

#[cfg(all(target_os = "linux", feature = "hwdecode"))]
#[derive(Debug)]
struct HostVulkanLease {
    import: Arc<VulkanImportLease>,
    _reservation: SurfaceReservation,
}

#[cfg(all(target_os = "linux", feature = "hwdecode"))]
impl ExternalTextureLease for HostVulkanLease {
    fn retained_bytes(&self) -> u64 {
        self.import.retained_bytes()
    }
    fn prepare_submission(&self) -> bool {
        self.import.prepare_submission();
        true
    }
    fn flush_submission(
        &self,
    ) -> Result<alpha2_render::SubmissionHold, alpha2_render::RenderError> {
        let hold = self.import.flush_submission().map_err(|error| {
            // The call and its VkResult are in the log.
            alpha2_os::diagnostic!(
                "alpha2 native: decoded surface synchronization failed: {error}"
            );
            alpha2_render::RenderError::ExternalTextureSync(error.gpu_fault())
        })?;
        Ok(alpha2_render::SubmissionHold::of(hold))
    }
    fn release_with_next_submission(&self) {
        self.import.release_with_next_submission();
    }
    fn submission_refused(&self) {
        self.import.submission_refused();
    }
    fn submitted(&self) {
        let _ = self.import.submitted();
    }
    fn staged_signals(&self) -> usize {
        self.import.staged_signals()
    }
}

#[cfg(all(target_os = "macos", feature = "hwdecode"))]
#[derive(Debug)]
struct HostMetalLease {
    import: Arc<MetalImportLease>,
    _reservation: SurfaceReservation,
}

#[cfg(all(target_os = "macos", feature = "hwdecode"))]
impl ExternalTextureLease for HostMetalLease {
    fn retained_bytes(&self) -> u64 {
        self.import.retained_bytes()
    }

    fn submitted(&self) {
        self.import.submitted();
    }
}

#[cfg(all(target_os = "windows", feature = "hwdecode"))]
#[derive(Debug)]
struct HostD3D12Lease {
    import: Arc<D3D12CopyLease>,
    _reservation: SurfaceReservation,
}

#[cfg(all(target_os = "windows", feature = "hwdecode"))]
impl ExternalTextureLease for HostD3D12Lease {
    fn retained_bytes(&self) -> u64 {
        self.import.retained_bytes()
    }

    fn prepare_submission(&self) -> bool {
        self.import.prepare_submission();
        true
    }

    fn submitted(&self) {
        self.import.submitted();
    }
}

pub(crate) fn refuse_hdr(
    color: ColorPolicy,
    frame: Option<alpha2_media::ColorMetadata>,
) -> Result<(), HostPipelineError> {
    if color == ColorPolicy::RejectHdr && frame.is_some_and(alpha2_render::is_hdr) {
        return Err(HostPipelineError::coded(
            "INVALID_INPUT",
            "the project refuses HDR sources (its color pipeline's hdr is \"reject\")",
        ));
    }
    Ok(())
}

/// Luma and chroma planes, then the alpha plane when the format has one.
pub(crate) fn yuv_source(
    frame: &DecodedVideoFrame,
    format: alpha2_media::YuvFormat,
    size: RenderSize,
) -> YuvFrame<'_> {
    let plane = |index: usize| {
        frame.planes.get(index).map_or(
            SourcePlane {
                bytes: &[],
                stride: 0,
            },
            |plane| SourcePlane {
                bytes: &plane.bytes,
                stride: plane.stride,
            },
        )
    };
    let colors = format.color_plane_count();
    // With interleaved chroma the third plane is not read: an empty one, never the alpha plane.
    let third = if colors == 3 {
        plane(2)
    } else {
        SourcePlane {
            bytes: &[],
            stride: 0,
        }
    };
    YuvFrame {
        format,
        planes: [plane(0), plane(1), third],
        alpha_plane: format.alpha.then(|| plane(colors)),
        size,
        alpha: 1.0,
        color: frame.color,
    }
}

/// # Errors
/// An HDR frame the color policy refuses, a plane count that does not match the pixel format, an
/// unsupported format, or a renderer failure.
pub fn upload_frame(
    renderer: &Renderer,
    fit: SourceFit,
    color: ColorPolicy,
    frame: &DecodedVideoFrame,
) -> Result<NativeUpload, HostPipelineError> {
    refuse_hdr(color, frame.color)?;
    let coded = frame
        .planes
        .first()
        .ok_or_else(|| HostPipelineError::new("native decoder frame has no planes"))?;
    let coded_size =
        RenderSize::new(coded.width, coded.height).map_err(HostPipelineError::from_error)?;
    let presentation = fit.stored(SourcePresentation {
        output_size: fit.canvas,
        canvas: fit.canvas,
        visible_rect: frame.visible_rect,
        orientation: frame.orientation,
        sample_aspect_ratio: (frame.sample_aspect_ratio.num, frame.sample_aspect_ratio.den),
        chroma_siting: frame.chroma_location,
    });
    let plane = |index: usize| {
        frame.planes.get(index).map_or(
            SourcePlane {
                bytes: &[],
                stride: 0,
            },
            |plane| SourcePlane {
                bytes: &plane.bytes,
                stride: plane.stride,
            },
        )
    };
    let upload_started = Instant::now();
    let (prepared, direct_yuv) = match frame.pixel_format {
        PixelFormat::Yuv(format) => {
            if frame.planes.len() != format.plane_count() {
                return Err(HostPipelineError::new(format!(
                    "native YUV decoder frame must contain {} planes",
                    format.plane_count()
                )));
            }
            let (prepared, diagnostics) = renderer
                .prepare_yuv_presented(yuv_source(frame, format, coded_size), presentation, color)
                .map_err(HostPipelineError::from_error)?;
            if diagnostics.iter().any(|diagnostic| {
                matches!(diagnostic, alpha2_render::ColorDiagnostic::UnsupportedHdr)
            }) {
                return Err(HostPipelineError::new("the project skips HDR sources"));
            }
            (prepared, true)
        }
        format @ (PixelFormat::Rgba8 | PixelFormat::Rgba8Premultiplied) => {
            if frame.planes.len() != 1 {
                return Err(HostPipelineError::new(
                    "native RGBA decoder frame must contain one plane",
                ));
            }
            let alpha = if format == PixelFormat::Rgba8Premultiplied {
                alpha2_render::SourceAlpha::Premultiplied
            } else {
                alpha2_render::SourceAlpha::Straight
            };
            let prepared = renderer
                .prepare_rgba8_presented(plane(0), coded_size, presentation, alpha)
                .map_err(HostPipelineError::from_error)?;
            (prepared, false)
        }
        PixelFormat::LinearRgbaF16 => {
            if frame.planes.len() != 1 {
                return Err(HostPipelineError::new(
                    "a linear RGBA frame must contain one plane",
                ));
            }
            let upload = renderer
                .write_linear_rgba16f(coded_size, plane(0))
                .map_err(HostPipelineError::from_error)?;
            let prepared = renderer
                .prepare_linear_presented(upload, coded_size, presentation)
                .map_err(HostPipelineError::from_error)?;
            (prepared, false)
        }
        other => {
            return Err(HostPipelineError::new(format!(
                "native decoder returned {other:?}"
            )));
        }
    };
    let (presented, pending) = prepared.into_parts();
    let view = presented.view().clone();
    Ok(NativeUpload {
        texture: UploadedTexture {
            view,
            pending,
            _texture: presented,
        },
        direct_yuv,
        surface_budget_stalled: false,
        timings: SourceUploadTimings {
            cpu_plane_upload: upload_started.elapsed(),
            ..SourceUploadTimings::default()
        },
    })
}

impl FrameProvider for NativeFrames {
    fn texture_for(&self, source: &SourceId, time: MediaTime) -> Option<SourceView<'_>> {
        self.frames
            .get(source, time)
            .map(|frame| SourceView::from_wgpu(&frame.texture.view))
            .or_else(|| {
                self.images
                    .get(source)
                    .map(|texture| SourceView::from_wgpu(&texture.view))
            })
    }

    fn source_key(&self, source: &SourceId, time: MediaTime) -> Option<RenderCacheKey> {
        export_source_key(
            self.cache_scope,
            source,
            self.frames.get(source, time).map(|frame| &frame.picture),
            self.images.contains_key(source),
        )
    }

    fn pending_source_work(
        &self,
        source: &SourceId,
        time: MediaTime,
    ) -> Option<&PendingSourceWork> {
        self.frames
            .get(source, time)
            .and_then(|frame| frame.texture.pending.as_ref())
            .or_else(|| {
                self.images
                    .get(source)
                    .and_then(|texture| texture.pending.as_ref())
            })
    }

    fn following_for(&self, source: &SourceId, time: MediaTime) -> Following<'_> {
        installed_following(
            self.cache_scope,
            source,
            self.frames.get(source, time),
            self.following.get(source, time),
        )
    }
}

/// The buffer one readback of a `layout` frame maps: its planes, packed on the GPU, with padded
/// rows.
pub fn estimated_staging_bytes(size: RenderSize, layout: alpha2_media::PixelLayout) -> u64 {
    // Pack textures return to the pool once their copy is submitted; only the mapped buffer stays
    // with the readback.
    alpha2_render::layout_staging_bytes(size, layout).unwrap_or(u64::MAX)
}

/// Source of request scopes for result-cache keys; every request takes a new one.
static NEXT_CACHE_SCOPE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A scope no other request on this process has.
pub(crate) fn next_cache_scope() -> u64 {
    NEXT_CACHE_SCOPE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// A source's picture is fixed within one request, so the key names the decoded picture (source,
/// decode generation, timestamp) rather than the requested time, or the still's source. The
/// request's `scope` comes first: requests share one renderer's result cache, and only the scope
/// keeps one request's keys from naming another's pictures.
pub(crate) fn export_source_key(
    scope: u64,
    source: &SourceId,
    picture: Option<&PhysicalFrameKey>,
    image: bool,
) -> Option<RenderCacheKey> {
    let mut hash = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&scope, &mut hash);
    if let Some(picture) = picture {
        std::hash::Hash::hash(&("frame", picture), &mut hash);
    } else if image {
        std::hash::Hash::hash(&(source.as_str(), "image"), &mut hash);
    } else {
        return None;
    }
    Some(RenderCacheKey::source(std::hash::Hasher::finish(&hash)))
}

#[cfg(feature = "hwencode")]
#[derive(Debug, Default)]
pub struct NativeRepack {
    /// The picture was a decoder surface read in place.
    pub hardware_import: bool,
    /// D3D12 copies rather than imports; zero where the surface was read in place or uploaded.
    pub gpu_copy_bytes: u64,
    pub import_fallback: bool,
    pub download_bytes: u64,
    pub download: Duration,
    pub surface_budget_stalled: bool,
    pub upload_bytes: u64,
    pub timings: SourceUploadTimings,
    /// Includes the surfaces of copies still in flight.
    pub native_surface_bytes: u64,
    pub native_surfaces: u32,
}

/// Whether the picture, shown as it is, is already the output frame: the renderer would not move,
/// scale, rotate or recolor it, and its chroma siting matches.
#[cfg(feature = "hwencode")]
pub(crate) fn check_repackable(
    metadata: &alpha2_native::NativeVideoFrameMetadata,
    size: RenderSize,
    encoding: alpha2_media::YuvEncoding,
) -> Result<(), String> {
    use alpha2_media::{ColorMetadata, YuvFormat};
    use alpha2_native::NativePlaneLayout;
    if metadata.alpha_plane {
        return Err("a decoded picture has an alpha plane".to_owned());
    }
    let visible = metadata.visible_rect;
    if (visible.width, visible.height) != (size.width, size.height) {
        return Err(format!(
            "a decoded picture is {}x{}, not the {}x{} output",
            visible.width, visible.height, size.width, size.height
        ));
    }
    if !metadata.orientation.is_upright() {
        return Err("a decoded picture is rotated or mirrored".to_owned());
    }
    let aspect = metadata.sample_aspect_ratio;
    if aspect != alpha2_media::SampleAspectRatio::default() {
        return Err(format!(
            "a decoded picture shows {}:{} pixels, which a render makes square",
            aspect.num, aspect.den
        ));
    }
    // The renderer decodes an undeclared picture as `UNDECLARED`.
    let color = metadata.color.unwrap_or(ColorMetadata::UNDECLARED);
    if color != encoding.color {
        return Err(format!(
            "a decoded picture is {color:?}, not the output's {:?}",
            encoding.color
        ));
    }
    if !alpha2_native::same_chroma_siting(metadata.chroma_location, encoding.chroma) {
        return Err(format!(
            "a decoded picture's chroma sits {:?}, not where the output's does ({:?})",
            metadata.chroma_location, encoding.chroma
        ));
    }
    if !matches!(
        metadata.plane_layout,
        NativePlaneLayout::GpuNv12 | NativePlaneLayout::GpuI420
    ) && metadata.plane_layout != NativePlaneLayout::CpuYuv(YuvFormat::I420)
        && metadata.plane_layout != NativePlaneLayout::CpuYuv(YuvFormat::NV12)
    {
        return Err(format!(
            "a decoded picture is {:?}, not 8-bit 4:2:0",
            metadata.plane_layout
        ));
    }
    Ok(())
}

#[cfg(feature = "hwencode")]
impl NativeGpuFrames {
    /// A decoder surface is read where it is and a CPU picture uploaded; a surface that cannot be
    /// imported is downloaded instead when this supply falls back at all.
    ///
    /// # Errors
    /// Why the picture is not the output's as it is, or why the copy failed.
    pub fn repack(
        &self,
        renderer: &Renderer,
        frame: &NativeVideoFrame,
        targets: alpha2_render::Nv12PlaneTargets<'_>,
        encoding: alpha2_media::YuvEncoding,
        timings: &mut alpha2_render::FrameSubmitTimings,
    ) -> Result<NativeRepack, HostPipelineError> {
        check_repackable(&frame.metadata(), self.size, encoding).map_err(HostPipelineError::new)?;
        let repack = match self.repack_native(renderer, frame, targets, timings) {
            Ok(repack) => repack,
            Err(SurfaceError::Import(error)) if frame.is_hardware() && self.import_fallback => {
                let download = Instant::now();
                let cpu = frame.to_cpu().map_err(|download| {
                    HostPipelineError::from_error(download).prefix(format!(
                        "{error}; downloading the surface instead also failed"
                    ))
                })?;
                let download = download.elapsed();
                let mut repack = repack_cpu(renderer, &cpu, targets, timings)?;
                repack.import_fallback = true;
                repack.download_bytes = plane_bytes(&cpu);
                repack.download = download;
                repack
            }
            Err(error) => return Err(error.into_error()),
        };
        let (native_surface_bytes, native_surfaces) = self.surface_usage();
        Ok(NativeRepack {
            native_surface_bytes,
            native_surfaces,
            ..repack
        })
    }

    #[cfg_attr(
        not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        )),
        allow(clippy::unused_self)
    )]
    fn surface_usage(&self) -> (u64, u32) {
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        {
            let usage = self.surface_budget.usage();
            (usage.bytes, usage.surfaces)
        }
        #[cfg(not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        )))]
        {
            (0, 0)
        }
    }

    #[cfg_attr(
        not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        )),
        allow(clippy::unused_self)
    )]
    #[allow(clippy::too_many_lines)]
    fn repack_native(
        &self,
        renderer: &Renderer,
        frame: &NativeVideoFrame,
        targets: alpha2_render::Nv12PlaneTargets<'_>,
        timings: &mut alpha2_render::FrameSubmitTimings,
    ) -> Result<NativeRepack, SurfaceError> {
        #[cfg(test)]
        self.injected_import_failure(frame)?;
        let (metadata, surface) = match frame {
            NativeVideoFrame::Cpu(frame) => {
                return Ok(repack_cpu(renderer, frame, targets, timings)?);
            }
            NativeVideoFrame::Hardware {
                metadata, surface, ..
            } => (metadata, surface),
        };
        #[cfg(all(target_os = "linux", feature = "hwdecode"))]
        {
            let context = self
                .vulkan
                .as_ref()
                .ok_or("hardware frame has no shared Vulkan context")?;
            let lease = Arc::clone(surface)
                .into_any()
                .downcast::<VulkanFrameLease>()
                .map_err(|_| "hardware frame is not an FFmpeg Vulkan surface")?;
            let (reservation, stalled, surface_budget_wait) =
                reserve_surface(renderer, &self.surface_budget, surface.retained_bytes())?;
            let import_started = Instant::now();
            let imported = context
                .import_surface(lease)
                .map_err(HostPipelineError::from_error)?;
            let external: Arc<dyn ExternalTextureLease> = Arc::new(HostVulkanLease {
                import: Arc::clone(&imported.lease),
                _reservation: reservation,
            });
            Ok(repack_imported(
                renderer,
                ImportedPlanes {
                    y: &imported.y,
                    uv: &imported.uv,
                    format: gpu_plane_format(imported.layout),
                    coded_size: imported.coded_size,
                    color: metadata.color,
                    lease: external,
                },
                metadata.visible_rect,
                targets,
                timings,
                SourceUploadTimings {
                    gpu_import: import_started.elapsed(),
                    surface_budget_wait,
                    ..SourceUploadTimings::default()
                },
                stalled,
            )?)
        }
        #[cfg(all(target_os = "macos", feature = "hwdecode"))]
        {
            let context = self
                .metal
                .as_ref()
                .ok_or("hardware frame has no shared Metal context")?;
            if metadata.device_identity != context.identity().device {
                return Err("VideoToolbox frame belongs to another Metal device".into());
            }
            let lease = Arc::clone(surface)
                .into_any()
                .downcast::<VideoToolboxFrameLease>()
                .map_err(|_| "hardware frame is not a VideoToolbox surface")?;
            let (reservation, stalled, surface_budget_wait) =
                reserve_surface(renderer, &self.surface_budget, surface.retained_bytes())?;
            let import_started = Instant::now();
            let imported = context
                .import_surface(lease)
                .map_err(HostPipelineError::from_error)?;
            let surface_color =
                videotoolbox_color(metadata.color, metadata.color_declared, &imported);
            let [x, y, width, height] = imported.visible_rect;
            let external: Arc<dyn ExternalTextureLease> = Arc::new(HostMetalLease {
                import: Arc::clone(&imported.lease),
                _reservation: reservation,
            });
            Ok(repack_imported(
                renderer,
                ImportedPlanes {
                    y: &imported.y,
                    uv: &imported.uv,
                    format: gpu_plane_format(imported.layout),
                    coded_size: imported.coded_size,
                    color: Some(surface_color),
                    lease: external,
                },
                alpha2_media::Rect {
                    x,
                    y,
                    width,
                    height,
                },
                targets,
                timings,
                SourceUploadTimings {
                    gpu_import: import_started.elapsed(),
                    surface_budget_wait,
                    ..SourceUploadTimings::default()
                },
                stalled,
            )?)
        }
        // A D3D12VA surface is copied rather than imported; both are held until the copy retires.
        #[cfg(all(target_os = "windows", feature = "hwdecode"))]
        {
            let context = self
                .d3d12
                .as_ref()
                .ok_or("hardware frame has no shared D3D12 context")?;
            if metadata.device_identity != context.identity().device {
                return Err("D3D12VA frame belongs to another D3D12 device".into());
            }
            let lease = Arc::clone(surface)
                .into_any()
                .downcast::<D3D12FrameLease>()
                .map_err(|_| "hardware frame is not a D3D12VA surface")?;
            let retained_bytes = surface.retained_bytes();
            let (reservation, stalled, surface_budget_wait) = reserve_surface(
                renderer,
                &self.surface_budget,
                retained_bytes.saturating_mul(crate::surface_plan::SURFACE_HOLDINGS),
            )?;
            let import_started = Instant::now();
            let imported = context
                .copy_surface(lease)
                .map_err(HostPipelineError::from_error)?;
            let external: Arc<dyn ExternalTextureLease> = Arc::new(HostD3D12Lease {
                import: Arc::clone(&imported.lease),
                _reservation: reservation,
            });
            let repack = repack_imported(
                renderer,
                ImportedPlanes {
                    y: &imported.y,
                    uv: &imported.uv,
                    format: gpu_plane_format(imported.layout),
                    coded_size: [imported.width, imported.height],
                    color: metadata.color,
                    lease: external,
                },
                metadata.visible_rect,
                targets,
                timings,
                SourceUploadTimings {
                    gpu_import: import_started.elapsed(),
                    surface_budget_wait,
                    ..SourceUploadTimings::default()
                },
                stalled,
            )?;
            Ok(NativeRepack {
                gpu_copy_bytes: retained_bytes,
                ..repack
            })
        }
        #[cfg(not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        )))]
        {
            let _ = (metadata, surface, renderer, targets, timings);
            Err("a hardware frame cannot be read in place on this host".into())
        }
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode",
    feature = "hwencode"
))]
struct ImportedPlanes<'a> {
    y: &'a wgpu::TextureView,
    uv: &'a wgpu::TextureView,
    format: alpha2_media::YuvFormat,
    coded_size: [u32; 2],
    color: Option<alpha2_media::ColorMetadata>,
    lease: Arc<dyn ExternalTextureLease>,
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode",
    feature = "hwencode"
))]
fn repack_imported(
    renderer: &Renderer,
    planes: ImportedPlanes<'_>,
    visible: alpha2_media::Rect,
    targets: alpha2_render::Nv12PlaneTargets<'_>,
    timings: &mut alpha2_render::FrameSubmitTimings,
    import: SourceUploadTimings,
    surface_budget_stalled: bool,
) -> Result<NativeRepack, HostPipelineError> {
    let size = RenderSize::new(planes.coded_size[0], planes.coded_size[1])
        .map_err(HostPipelineError::from_error)?;
    renderer
        .repack_nv12_timed(
            alpha2_render::RepackSource::Gpu {
                planes: GpuVideoPlanes {
                    y: planes.y,
                    chroma: planes.uv,
                    v: None,
                    format: planes.format,
                    size,
                    alpha: 1.0,
                    color: planes.color,
                },
                lease: planes.lease,
            },
            visible,
            targets,
            timings,
        )
        .map_err(HostPipelineError::from_error)?;
    Ok(NativeRepack {
        hardware_import: true,
        surface_budget_stalled,
        timings: import,
        ..NativeRepack::default()
    })
}

#[cfg(feature = "hwencode")]
fn repack_cpu(
    renderer: &Renderer,
    frame: &DecodedVideoFrame,
    targets: alpha2_render::Nv12PlaneTargets<'_>,
    timings: &mut alpha2_render::FrameSubmitTimings,
) -> Result<NativeRepack, HostPipelineError> {
    let PixelFormat::Yuv(format) = frame.pixel_format else {
        return Err(HostPipelineError::new(format!(
            "a decoded picture is {:?}",
            frame.pixel_format
        )));
    };
    let coded = frame
        .planes
        .first()
        .ok_or_else(|| HostPipelineError::new("native decoder frame has no planes"))?;
    let size = RenderSize::new(coded.width, coded.height).map_err(HostPipelineError::from_error)?;
    let plane = |index: usize| {
        frame.planes.get(index).map_or(
            SourcePlane {
                bytes: &[],
                stride: 0,
            },
            |plane| SourcePlane {
                bytes: &plane.bytes,
                stride: plane.stride,
            },
        )
    };
    // The upload is written inside the repack's submission, so its time is in the submit spans.
    renderer
        .repack_nv12_timed(
            alpha2_render::RepackSource::Cpu(YuvFrame {
                format,
                planes: [plane(0), plane(1), plane(2)],
                alpha_plane: None,
                size,
                alpha: 1.0,
                color: frame.color,
            }),
            frame.visible_rect,
            targets,
            timings,
        )
        .map_err(HostPipelineError::from_error)?;
    Ok(NativeRepack {
        upload_bytes: frame
            .planes
            .iter()
            .map(|plane| u64::try_from(plane.bytes.len()).unwrap_or(u64::MAX))
            .sum(),
        ..NativeRepack::default()
    })
}

/// A declared colour as it is, else the stream's colour with the range the pixel buffer's format
/// says. A buffer whose range differs from an undeclared stream's tag is reported once per pair
/// of format and tag.
#[cfg(all(target_os = "macos", feature = "hwdecode"))]
fn videotoolbox_color(
    tagged: Option<alpha2_media::ColorMetadata>,
    declared: bool,
    imported: &alpha2_native_gpu::ImportedMetalFrame,
) -> alpha2_media::ColorMetadata {
    use alpha2_media::ColorRange;
    static REPORTED: std::sync::Mutex<Vec<(String, bool)>> = std::sync::Mutex::new(Vec::new());
    let color = tagged.unwrap_or(alpha2_media::ColorMetadata::UNDECLARED);
    if declared {
        return color;
    }
    let range = if imported.full_range {
        ColorRange::Full
    } else {
        ColorRange::Limited
    };
    if color.range != range
        && let Ok(mut reported) = REPORTED.lock()
    {
        let key = (
            imported.pixel_format.clone(),
            color.range == ColorRange::Full,
        );
        if !reported.contains(&key) {
            alpha2_os::diagnostic!(
                "alpha2-host: VideoToolbox returned {} for a {}-range stream; its samples are read \
                 as {} range",
                imported.pixel_format,
                if key.1 { "full" } else { "limited" },
                if imported.full_range {
                    "full"
                } else {
                    "limited"
                }
            );
            reported.push(key);
        }
    }
    alpha2_media::ColorMetadata { range, ..color }
}

fn plane_bytes(frame: &alpha2_media::DecodedVideoFrame) -> u64 {
    frame
        .planes
        .iter()
        .map(|plane| plane.bytes.len() as u64)
        .sum()
}
