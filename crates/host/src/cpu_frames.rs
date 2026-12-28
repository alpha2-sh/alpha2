//! The CPU renderer's frame provider; decoded planes are lent as they are, never copied.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use alpha2_engine::{Following, FollowingFrame, FrameProvider};
use alpha2_eval::SourceReductions;
use alpha2_media::{DecodedVideoFrame, PixelFormat, SourceId};
use alpha2_model::MediaKind;
use alpha2_native::NativeVideoFrame;
use alpha2_render::{
    ColorPolicy, CpuRenderer, CpuSource, RenderCacheKey, RenderSize, RgbaPixels, SourceAlpha,
    SourceFit, SourcePlane, SourcePresentation, SourceView, YuvFrame, YuvPlanes,
};
use alpha2_time::MediaTime;

use crate::decode::{DecodedFollowing, DecodedFrameSet, DecodedSourceFrame};
use crate::error::HostPipelineError;
use crate::frames::{
    FrameInstallMetrics, PhysicalFrameKey, RequestedFrames, export_source_key, following_pictures,
    refuse_hdr, yuv_source,
};

#[derive(Debug)]
struct DecodedPlanes {
    frame: Arc<NativeVideoFrame>,
    format: alpha2_media::YuvFormat,
    size: RenderSize,
}

impl DecodedPlanes {
    fn decoded(&self) -> &DecodedVideoFrame {
        match &*self.frame {
            NativeVideoFrame::Cpu(frame) => frame,
            NativeVideoFrame::Hardware { .. } => unreachable!("only CPU frames are held"),
        }
    }
}

impl YuvPlanes for DecodedPlanes {
    fn frame(&self) -> YuvFrame<'_> {
        yuv_source(self.decoded(), self.format, self.size)
    }
}

#[derive(Debug)]
struct DecodedRgba(Arc<NativeVideoFrame>);

impl RgbaPixels for DecodedRgba {
    fn plane(&self) -> SourcePlane<'_> {
        match &*self.0 {
            NativeVideoFrame::Cpu(frame) => frame.planes.first().map_or(
                SourcePlane {
                    bytes: &[],
                    stride: 0,
                },
                |plane| SourcePlane {
                    bytes: &plane.bytes,
                    stride: plane.stride,
                },
            ),
            NativeVideoFrame::Hardware { .. } => SourcePlane {
                bytes: &[],
                stride: 0,
            },
        }
    }
}

/// The CPU counterpart of [`crate::frames::upload_frame`].
///
/// # Errors
/// An HDR frame the color policy refuses, a hardware frame, a plane count that does not match the
/// pixel format, or an unsupported format.
pub fn present_frame(
    renderer: &CpuRenderer,
    fit: SourceFit,
    color: ColorPolicy,
    frame: &Arc<NativeVideoFrame>,
) -> Result<CpuSource, HostPipelineError> {
    let NativeVideoFrame::Cpu(decoded) = &**frame else {
        return Err(HostPipelineError::internal(
            "the CPU renderer was given a hardware-decoded frame",
        ));
    };
    refuse_hdr(color, decoded.color)?;
    let coded = decoded
        .planes
        .first()
        .ok_or_else(|| HostPipelineError::new("native decoder frame has no planes"))?;
    let coded_size =
        RenderSize::new(coded.width, coded.height).map_err(HostPipelineError::from_error)?;
    let presentation = fit.stored(SourcePresentation {
        output_size: fit.canvas,
        canvas: fit.canvas,
        visible_rect: decoded.visible_rect,
        orientation: decoded.orientation,
        sample_aspect_ratio: (
            decoded.sample_aspect_ratio.num,
            decoded.sample_aspect_ratio.den,
        ),
        chroma_siting: decoded.chroma_location,
    });
    match decoded.pixel_format {
        PixelFormat::Yuv(format) => {
            if decoded.planes.len() != format.plane_count() {
                return Err(HostPipelineError::new(format!(
                    "native YUV decoder frame must contain {} planes",
                    format.plane_count()
                )));
            }
            let planes = Arc::new(DecodedPlanes {
                frame: Arc::clone(frame),
                format,
                size: coded_size,
            });
            let (source, diagnostics) = renderer
                .present_yuv(planes, presentation, color)
                .map_err(HostPipelineError::from_error)?;
            if diagnostics.iter().any(|diagnostic| {
                matches!(diagnostic, alpha2_render::ColorDiagnostic::UnsupportedHdr)
            }) {
                return Err(HostPipelineError::new("the project skips HDR sources"));
            }
            Ok(source)
        }
        format @ (PixelFormat::Rgba8
        | PixelFormat::Rgba8Premultiplied
        | PixelFormat::LinearRgbaF16) => {
            if decoded.planes.len() != 1 {
                return Err(HostPipelineError::new(
                    "a native RGBA frame must contain one plane",
                ));
            }
            let pixels = Arc::new(DecodedRgba(Arc::clone(frame)));
            let stride = coded.stride;
            match format {
                PixelFormat::LinearRgbaF16 => {
                    renderer.present_linear_rgba16f(pixels, coded_size, stride, presentation)
                }
                PixelFormat::Rgba8Premultiplied => renderer.present_rgba8(
                    pixels,
                    coded_size,
                    stride,
                    presentation,
                    SourceAlpha::Premultiplied,
                ),
                _ => renderer.present_rgba8(
                    pixels,
                    coded_size,
                    stride,
                    presentation,
                    SourceAlpha::Straight,
                ),
            }
            .map_err(HostPipelineError::from_error)
        }
        other => Err(HostPipelineError::new(format!(
            "native decoder returned {other:?}"
        ))),
    }
}

pub struct CpuInstalledFrame {
    picture: PhysicalFrameKey,
    source: Arc<CpuSource>,
}

pub struct NativeCpuFrames {
    pub size: RenderSize,
    pub reductions: SourceReductions,
    cache_scope: u64,
    pub color: ColorPolicy,
    generation: Option<u64>,
    frames: RequestedFrames<CpuInstalledFrame>,
    following: RequestedFrames<Option<CpuInstalledFrame>>,
    physical_frames: HashMap<PhysicalFrameKey, Arc<CpuSource>>,
    /// Only the stills the last frame showed.
    images: HashMap<SourceId, CpuSource>,
    /// Stills that arrived with a cached frame, kept for the next rendered frame.
    waiting_images: HashMap<SourceId, Arc<NativeVideoFrame>>,
}

impl NativeCpuFrames {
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
        }
    }

    fn fit(&self, source: &SourceId) -> SourceFit {
        SourceFit {
            canvas: self.size,
            reduction: self.reductions.of(source),
        }
    }

    fn keep_stills(&mut self, stills: &[SourceId]) {
        self.images.retain(|source, _| stills.contains(source));
        self.waiting_images
            .retain(|source, _| stills.contains(source));
    }

    /// Takes a frame set whose frame the render cache holds.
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
        renderer: &CpuRenderer,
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
                let source = present_frame(
                    renderer,
                    self.fit(&decoded.source),
                    self.color,
                    &decoded.frame,
                )?;
                metrics.rgba_fallback_frames = metrics.rgba_fallback_frames.saturating_add(1);
                self.images.insert(decoded.source, source);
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
            let presented = present_frame(renderer, self.fit(&source), self.color, &frame)?;
            self.images.insert(source, presented);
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
        Ok(metrics)
    }

    fn install_video(
        &mut self,
        renderer: &CpuRenderer,
        generation: u64,
        decoded: &DecodedSourceFrame,
        metrics: &mut FrameInstallMetrics,
    ) -> Result<(), HostPipelineError> {
        if self.frames.contains(&decoded.source, decoded.requested) {
            return Ok(());
        }
        let picture = PhysicalFrameKey::new(generation, &decoded.source, &decoded.frame);
        let source = self.picture_source(renderer, &picture, &decoded.frame, metrics)?;
        self.frames.insert(
            &decoded.source,
            decoded.requested,
            CpuInstalledFrame { picture, source },
        );
        Ok(())
    }

    fn picture_source(
        &mut self,
        renderer: &CpuRenderer,
        picture: &PhysicalFrameKey,
        frame: &Arc<NativeVideoFrame>,
        metrics: &mut FrameInstallMetrics,
    ) -> Result<Arc<CpuSource>, HostPipelineError> {
        if let Some(source) = self.physical_frames.get(picture) {
            metrics.physical_reuses = metrics.physical_reuses.saturating_add(1);
            return Ok(Arc::clone(source));
        }
        let source = Arc::new(present_frame(
            renderer,
            self.fit(picture.source()),
            self.color,
            frame,
        )?);
        metrics.direct_yuv_frames = metrics.direct_yuv_frames.saturating_add(1);
        self.physical_frames
            .insert(picture.clone(), Arc::clone(&source));
        Ok(source)
    }

    fn install_following(
        &mut self,
        renderer: &CpuRenderer,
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
                let source = self.picture_source(renderer, &picture, frame, metrics)?;
                Some(CpuInstalledFrame { picture, source })
            }
        };
        self.following
            .insert(&decoded.source, decoded.requested, installed);
        Ok(())
    }
}

impl FrameProvider for NativeCpuFrames {
    fn texture_for(&self, source: &SourceId, time: MediaTime) -> Option<SourceView<'_>> {
        self.frames
            .get(source, time)
            .map(|frame| SourceView::cpu(&frame.source))
            .or_else(|| self.images.get(source).map(SourceView::cpu))
    }

    fn source_key(&self, source: &SourceId, time: MediaTime) -> Option<RenderCacheKey> {
        export_source_key(
            self.cache_scope,
            source,
            self.frames.get(source, time).map(|frame| &frame.picture),
            self.images.contains_key(source),
        )
    }

    fn following_for(&self, source: &SourceId, time: MediaTime) -> Following<'_> {
        let Some(presented) = self.frames.get(source, time) else {
            return Following::Last;
        };
        match self.following.get(source, time) {
            None => Following::Pending,
            Some(None) => Following::Last,
            Some(Some(frame)) => Following::Frame(FollowingFrame {
                view: SourceView::cpu(&frame.source),
                key: export_source_key(self.cache_scope, source, Some(&frame.picture), false),
                pending: None,
                presented_at: presented.picture.pts(),
                at: frame.picture.pts(),
            }),
        }
    }
}
