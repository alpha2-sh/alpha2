use alpha2_eval::FrameNeed;
use alpha2_media::{PixelLayout, SourceId, VideoCodec, YuvEncoding};
use alpha2_render::{FrameSubmitTimings, Renderer, Yuv420pReadback, Yuv420pTargets};
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND, TimeRange};
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

use crate::schedule::frame_times;
use crate::{
    EngineError, EngineProject, FrameProvider, FrameRenderer, GpuFrameRenderer, MissingFramePolicy,
    QualityProfile,
};

/// Largest frame schedule accepted by one export operation.
pub const MAX_EXPORT_FRAMES: u64 = 10_000_000;
const MAX_PREFETCH_FRAMES: u32 = 120;

/// Decode requirements for one scheduled export frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportFrameNeeds {
    /// Zero-based frame position inside the export operation.
    pub index: u64,
    /// Exact rational frame timestamp on the project timeline.
    pub time: MediaTime,
    /// Deduplicated source frames required before rendering this timestamp.
    pub needs: Vec<FrameNeed>,
}

/// Completed and total frame counts for deterministic export.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ExportProgress {
    /// Successfully rendered frames.
    pub completed: u64,
    /// Frame intervals that intersect the export range.
    pub total: u64,
}

impl ExportProgress {
    /// Completion ratio in the inclusive range zero to one.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn fraction(self) -> f64 {
        if self.total == 0 {
            1.0
        } else {
            self.completed as f64 / self.total as f64
        }
    }
}

/// Outcome of one non-blocking exporter step.
#[derive(Debug)]
// Almost every step renders a frame, so boxing the readback would allocate once per frame.
#[allow(clippy::large_enum_variant)]
pub enum ExportStep {
    /// Required decoded frames are not available; retry without advancing.
    Waiting {
        /// Timeline timestamp that remains pending.
        time: MediaTime,
        /// Sources the host must provide before retrying.
        missing_sources: Vec<SourceId>,
    },
    /// One frame was rendered and the cursor advanced exactly once.
    Rendered {
        /// Zero-based position inside this export operation.
        index: u64,
        /// Exact rational-frame timestamp.
        time: MediaTime,
        /// Submitted planar YUV420 readback for the encoder.
        readback: Yuv420pReadback,
    },
    /// Every scheduled frame has been produced.
    Complete,
}

/// One step of an export that leaves its picture as a rendered texture.
#[derive(Debug)]
pub enum ExportTextureStep<I = alpha2_render::RenderedTexture> {
    /// Required decoded frames are not available; retry without advancing.
    Waiting {
        /// Timeline timestamp that remains pending.
        time: MediaTime,
        /// Sources the host must provide before retrying.
        missing_sources: Vec<SourceId>,
    },
    /// One frame was rendered and the cursor advanced exactly once.
    Rendered {
        /// Zero-based position inside this export operation.
        index: u64,
        /// Exact rational-frame timestamp.
        time: MediaTime,
        /// The frame at export quality: a submitted texture in the intermediate format on the GPU,
        /// an image on the CPU.
        texture: I,
    },
    /// Every scheduled frame has been produced.
    Complete,
}

/// One step of an export that packs its picture straight into caller-owned planes.
#[derive(Debug)]
pub enum ExportPlaneStep {
    /// Required decoded frames are not available; retry without advancing.
    Waiting {
        /// Timeline timestamp that remains pending.
        time: MediaTime,
        /// Sources the host must provide before retrying.
        missing_sources: Vec<SourceId>,
    },
    /// One frame was packed into the caller's planes and the cursor advanced.
    Rendered {
        /// Zero-based position inside this export operation.
        index: u64,
        /// Exact rational-frame timestamp.
        time: MediaTime,
    },
    /// Every scheduled frame has been produced.
    Complete,
}

/// Where one [`Exporter::render_next_timed`] step spent its time.
///
/// Splits `frameSubmitMs` (evaluation, graph construction and submission) so a regression can
/// be attributed.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportStepTimings {
    /// Evaluating the timeline at this frame's timestamp.
    pub evaluate: Duration,
    /// Applying the quality profile, which also trims the texture pool to its budget.
    pub prepare: Duration,
    /// Everything the renderer did with the evaluated frame.
    pub submit: FrameSubmitTimings,
}

impl ExportStepTimings {
    /// Adds another step's spans to these, saturating on overflow.
    #[must_use]
    pub fn merged(self, other: Self) -> Self {
        Self {
            evaluate: self.evaluate.saturating_add(other.evaluate),
            prepare: self.prepare.saturating_add(other.prepare),
            submit: self.submit.merged(other.submit),
        }
    }
}

/// Deterministic, retryable frame-sequence runner.
#[derive(Clone, Debug)]
pub struct Exporter {
    /// The [`EngineProject::generation`] it renders.
    snapshot: u64,
    quality: QualityProfile,
    encoding: YuvEncoding,
    pixels: PixelLayout,
    /// Whether frames draw the project background (ignored when the layout keeps alpha).
    background: bool,
    frame_rate: FrameRate,
    effective_range: TimeRange,
    drawn_range: TimeRange,
    next_frame: i64,
    end_frame: i64,
    completed: u64,
    total: u64,
    drawn_at: Option<Arc<[MediaTime]>>,
}

impl Exporter {
    /// Creates an exporter for frame intervals intersecting a half-open timeline range.
    ///
    /// All refusals happen here, before a host opens an encoder: 4:2:0 output at `quality` must
    /// have even dimensions, frames are packed per [`YuvEncoding::export`] for `codec`, and no
    /// frame of the range shows a composition that cannot draw. Later steps refuse any other
    /// snapshot with [`EngineError::ExportProjectChanged`].
    ///
    /// # Errors
    /// Returns an error for an empty range, invalid quality, timeline overflow,
    /// [`EngineError::OddExportDimensions`], or the error the first frame showing a composition
    /// that cannot draw would fail with.
    pub fn new(
        snapshot: &EngineProject,
        range: TimeRange,
        frame_rate: FrameRate,
        quality: QualityProfile,
        codec: VideoCodec,
    ) -> Result<Self, EngineError> {
        quality.export_size(&snapshot.project().settings)?;
        let exporter = Self::over(
            snapshot,
            range,
            frame_rate,
            quality,
            YuvEncoding::export(codec),
        )?;
        exporter.check_compositions(snapshot)?;
        Ok(exporter)
    }

    /// Evaluates the first frame of each clip whose composition cannot draw
    /// ([`EngineProject::plan_errors`]), so the export fails as that frame would before frame 0.
    fn check_compositions(&self, snapshot: &EngineProject) -> Result<(), EngineError> {
        for error in snapshot.plan_errors(self.effective_range) {
            let alpha2_eval::EvalError::IncompleteComposition { clip, .. } = &error else {
                return Err(error.into());
            };
            let Some(shown) = snapshot
                .project()
                .timeline
                .tracks
                .iter()
                .flat_map(|track| &track.clips)
                .find(|candidate| candidate.id == *clip)
                .and_then(|candidate| candidate.timeline_range.intersection(self.effective_range))
            else {
                continue;
            };
            let frame = first_frame_at_or_after(self.frame_rate, shown.start())?;
            let time = self
                .frame_rate
                .frame_start(frame)
                .ok_or(EngineError::OutOfRange)?;
            // A clip shorter than a frame can lie between two frame times and is never drawn.
            if time < shown.end() {
                self.evaluate(snapshot, time)?;
            }
        }
        Ok(())
    }

    /// An exporter of the single `frame_rate` frame containing `time`, for hosts that take the
    /// picture via [`Self::render_next_texture`] rather than 4:2:0, so odd sizes are allowed.
    ///
    /// # Errors
    /// Returns an error for invalid quality or a time past the timeline.
    pub fn still(
        snapshot: &EngineProject,
        time: MediaTime,
        frame_rate: FrameRate,
        quality: QualityProfile,
    ) -> Result<Self, EngineError> {
        quality.render_size(&snapshot.project().settings)?;
        let range = TimeRange::new(
            time,
            MediaTime::from_ticks(time.ticks().checked_add(1).ok_or(EngineError::OutOfRange)?),
        )
        .map_err(|_| EngineError::OutOfRange)?;
        Self::over(
            snapshot,
            range,
            frame_rate,
            quality,
            YuvEncoding::export(VideoCodec::H264),
        )
    }

    fn over(
        snapshot: &EngineProject,
        range: TimeRange,
        frame_rate: FrameRate,
        quality: QualityProfile,
        encoding: YuvEncoding,
    ) -> Result<Self, EngineError> {
        let span = FrameSpan::of(range, frame_rate)?;
        if span.total > MAX_EXPORT_FRAMES {
            return Err(EngineError::ExportTooLarge {
                frames: span.total,
                maximum: MAX_EXPORT_FRAMES,
            });
        }
        let effective_range = span.effective_range(frame_rate)?;
        let FrameSpan {
            next_frame,
            end_frame,
            total,
        } = span;
        Ok(Self {
            snapshot: snapshot.generation(),
            quality,
            encoding,
            pixels: PixelLayout::YUV420P,
            background: true,
            frame_rate,
            effective_range,
            drawn_range: effective_range,
            next_frame,
            end_frame,
            completed: 0,
            total,
            drawn_at: None,
        })
    }

    /// This exporter drawing its frame `n` at `times[n]`, for an output that shows every picture
    /// of a source without a constant frame rate. [`Self::output_time`] stays on the frame grid.
    ///
    /// # Errors
    /// Returns [`EngineError::OutOfRange`] unless `times` has one time per frame, each later than
    /// the one before.
    pub fn with_frame_times(mut self, times: Arc<[MediaTime]>) -> Result<Self, EngineError> {
        if u64::try_from(times.len()) != Ok(self.total)
            || times.windows(2).any(|pair| pair[1] <= pair[0])
        {
            return Err(EngineError::OutOfRange);
        }
        let (Some(first), Some(last)) = (times.first(), times.last()) else {
            return Err(EngineError::OutOfRange);
        };
        let end = last
            .checked_add(MediaTime::from_ticks(1))
            .ok_or(EngineError::OutOfRange)?;
        self.drawn_range = TimeRange::new(*first, end).map_err(|_| EngineError::OutOfRange)?;
        self.drawn_at = Some(times);
        Ok(self)
    }

    /// Where frame `index` of this export starts in the output, whose first frame starts at zero.
    ///
    /// # Errors
    /// Returns [`EngineError::OutOfRange`] on timeline overflow.
    pub fn output_time(&self, index: u64) -> Result<MediaTime, EngineError> {
        let index = i64::try_from(index).map_err(|_| EngineError::OutOfRange)?;
        let first = self
            .frame_rate
            .frame_at_or_before(self.effective_range.start())
            .ok_or(EngineError::OutOfRange)?;
        let start = first
            .checked_add(index)
            .and_then(|frame| self.frame_rate.frame_start(frame))
            .ok_or(EngineError::OutOfRange)?;
        Ok(MediaTime::from_ticks(
            start.ticks() - self.effective_range.start().ticks(),
        ))
    }

    /// How this export's frames are packed into 4:2:0 YUV.
    #[must_use]
    pub const fn encoding(&self) -> YuvEncoding {
        self.encoding
    }

    /// This exporter writing `pixels` ([`alpha2_media::resolve_pixels`]) instead of 8-bit 4:2:0.
    /// A layout with alpha drops the project background. The even-size rule of [`Self::new`]
    /// still applies, 4:4:4 included.
    #[must_use]
    pub const fn with_pixels(mut self, pixels: PixelLayout) -> Self {
        self.pixels = pixels;
        self
    }

    /// The layout this export's frames are packed in.
    #[must_use]
    pub const fn pixels(&self) -> PixelLayout {
        self.pixels
    }

    /// This exporter with the project background drawn or, if `drawn` is false, replaced by
    /// transparent black (for example a still taken via [`Self::render_next_texture`]).
    #[must_use]
    pub const fn with_background(mut self, drawn: bool) -> Self {
        self.background = drawn;
        self
    }

    fn evaluate<'a>(
        &self,
        project: &'a EngineProject,
        time: MediaTime,
    ) -> Result<alpha2_eval::FrameDesc<'a>, EngineError> {
        let mut frame = project.evaluate(time)?;
        if self.pixels.alpha || !self.background {
            frame.background = None;
        }
        self.quality.cap_shutter(&mut frame);
        Ok(frame)
    }

    /// The timeline range this export covers: the requested range widened to
    /// the frame grid, `[floor(start), ceil(end))`.
    ///
    /// The first frame may start up to one frame before the request. Its start is the output's
    /// zero, so hosts place audio and report the export from this range.
    #[must_use]
    pub const fn effective_range(&self) -> TimeRange {
        self.effective_range
    }

    /// The timeline range this export reads: [`Self::effective_range`], or from the first to the
    /// last time of [`Self::with_frame_times`].
    #[must_use]
    pub const fn drawn_range(&self) -> TimeRange {
        self.drawn_range
    }

    /// The [`export_audio_window`] of [`Self::effective_range`] at `sample_rate`.
    ///
    /// # Errors
    /// Returns [`EngineError::OutOfRange`] when the range does not fit in
    /// memory-addressable samples.
    pub fn audio_window(&self, sample_rate: u32) -> Result<ExportAudioWindow, EngineError> {
        export_audio_window(self.effective_range, sample_rate)
    }

    /// Creates an exporter over the whole project from time 0
    /// ([`alpha2_model::Project::default_export_range`]), packed for `codec`.
    ///
    /// # Errors
    /// Returns an error for an empty project or invalid schedule.
    pub fn for_project(
        project: &EngineProject,
        quality: QualityProfile,
        codec: VideoCodec,
    ) -> Result<Self, EngineError> {
        let range = project
            .project()
            .default_export_range()
            .ok_or(EngineError::EmptyExportRange)?;
        Self::new(
            project,
            range,
            project.project().settings.frame_rate,
            quality,
            codec,
        )
    }

    /// The only policy an export can apply.
    ///
    /// Export output must not depend on decode timing: pipelined and synchronous exports are
    /// byte-identical. Repeating a late frame would break that, so this is a constant.
    /// [`Player`] can choose differently because real-time playback has no such guarantee.
    ///
    /// [`Player`]: crate::Player
    pub const MISSING_FRAME_POLICY: MissingFramePolicy = MissingFramePolicy::Wait;

    /// Returns the policy used when source frames are unavailable.
    #[must_use]
    pub const fn missing_frame_policy(&self) -> MissingFramePolicy {
        Self::MISSING_FRAME_POLICY
    }

    /// Returns current deterministic export progress.
    #[must_use]
    pub const fn progress(&self) -> ExportProgress {
        ExportProgress {
            completed: self.completed,
            total: self.total,
        }
    }

    /// The size frames of `project` render at, for preparing captions.
    ///
    /// # Errors
    /// Returns an error when the quality profile cannot size the project.
    pub fn render_size(
        &self,
        project: &EngineProject,
    ) -> Result<alpha2_render::RenderSize, EngineError> {
        self.quality.render_size(&project.project().settings)
    }

    fn check(&self, project: &EngineProject) -> Result<(), EngineError> {
        if project.generation() == self.snapshot {
            Ok(())
        } else {
            Err(EngineError::ExportProjectChanged)
        }
    }

    /// Returns the pending frame timestamp, or `None` after completion.
    #[must_use]
    pub fn pending_time(&self) -> Option<MediaTime> {
        if self.next_frame >= self.end_frame {
            return None;
        }
        match &self.drawn_at {
            Some(times) => times.get(usize::try_from(self.completed).ok()?).copied(),
            None => self.frame_rate.frame_start(self.next_frame),
        }
    }

    /// Skips rendering the pending frame (supplied elsewhere, such as an earlier bake) and
    /// advances the cursor as a render would. Returns its index and time, or `None` when done.
    ///
    /// # Errors
    /// Returns [`EngineError::OutOfRange`] if the cursor would overflow.
    pub fn take_next(&mut self) -> Result<Option<(u64, MediaTime)>, EngineError> {
        let Some(time) = self.pending_time() else {
            return Ok(None);
        };
        let index = self.completed;
        self.next_frame = self
            .next_frame
            .checked_add(1)
            .ok_or(EngineError::OutOfRange)?;
        self.completed += 1;
        Ok(Some((index, time)))
    }

    /// The frame grid the export renders on.
    #[must_use]
    pub const fn frame_rate(&self) -> FrameRate {
        self.frame_rate
    }

    /// The times of the pending frame and up to `frames - 1` after it, without moving the
    /// cursor. `frames` is clamped as in [`Self::prefetch_needs`].
    ///
    /// # Errors
    /// Returns [`EngineError::OutOfRange`] if a time overflows.
    pub fn upcoming_times(&self, frames: u32) -> Result<Vec<MediaTime>, EngineError> {
        let frames = frames.min(MAX_PREFETCH_FRAMES);
        if let Some(times) = &self.drawn_at {
            return Ok(usize::try_from(self.completed)
                .ok()
                .and_then(|next| times.get(next..))
                .unwrap_or_default()
                .iter()
                .take(usize::try_from(frames).unwrap_or(usize::MAX))
                .copied()
                .collect());
        }
        Ok(frame_times(
            self.frame_rate,
            self.next_frame,
            frames,
            Some(self.end_frame),
        )?
        .into_iter()
        .map(|(_, time)| time)
        .collect())
    }

    /// Returns decode requirements for the pending frame and bounded lookahead.
    ///
    /// The cursor is not changed. `frames` counts the current frame and is clamped to 120.
    ///
    /// # Errors
    /// Returns evaluation or timeline overflow errors, and
    /// [`EngineError::ExportProjectChanged`] for another snapshot.
    pub fn prefetch_needs(
        &self,
        project: &EngineProject,
        frames: u32,
    ) -> Result<Vec<ExportFrameNeeds>, EngineError> {
        self.check(project)?;
        self.upcoming_times(frames)?
            .into_iter()
            .enumerate()
            .map(|(offset, time)| {
                let offset = u64::try_from(offset).map_err(|_| EngineError::OutOfRange)?;
                let index = self
                    .completed
                    .checked_add(offset)
                    .ok_or(EngineError::OutOfRange)?;
                Ok(ExportFrameNeeds {
                    index,
                    time,
                    needs: project.frame_needs(time)?,
                })
            })
            .collect()
    }

    /// Attempts one frame without blocking on host decode.
    ///
    /// Waiting does not change progress. A successful render advances the
    /// exact rational frame cursor once, so retries cannot skip timestamps.
    ///
    /// # Errors
    /// Returns timeline evaluation, quality, or rendering failures, and
    /// [`EngineError::ExportProjectChanged`] for another snapshot.
    pub fn render_next(
        &mut self,
        project: &EngineProject,
        renderer: &Renderer,
        frames: &dyn FrameProvider,
    ) -> Result<ExportStep, EngineError> {
        self.render_next_measured(project, renderer, frames, None)
    }

    /// Attempts one frame and reports where the step spent its time.
    ///
    /// Renders exactly what [`Exporter::render_next`] does. A waiting step records only the
    /// stages that ran.
    ///
    /// # Errors
    /// Returns timeline evaluation, quality, or rendering failures, and
    /// [`EngineError::ExportProjectChanged`] for another snapshot.
    pub fn render_next_timed(
        &mut self,
        project: &EngineProject,
        renderer: &Renderer,
        frames: &dyn FrameProvider,
        timings: &mut ExportStepTimings,
    ) -> Result<ExportStep, EngineError> {
        self.render_next_measured(project, renderer, frames, Some(timings))
    }

    /// Renders the next frame straight into caller-owned NV12 or P010 plane textures.
    ///
    /// Readback-free counterpart of [`Self::render_next_timed`] with identical cursor
    /// accounting.
    ///
    /// # Errors
    /// Returns an engine error when evaluation or rendering fails, and
    /// [`EngineError::ExportProjectChanged`] for another snapshot.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn render_next_nv12_timed(
        &mut self,
        project: &EngineProject,
        renderer: &Renderer,
        frames: &dyn FrameProvider,
        planes: alpha2_render::Nv12PlaneTargets<'_>,
        timings: &mut ExportStepTimings,
    ) -> Result<ExportPlaneStep, EngineError> {
        self.check(project)?;
        let Some(time) = self.pending_time() else {
            return Ok(ExportPlaneStep::Complete);
        };
        let evaluate_started = Instant::now();
        let frame = self.evaluate(project, time)?;
        crate::frame::check_frame_effects(renderer, &frame)?;
        let prepare_started = Instant::now();
        let evaluate = prepare_started.duration_since(evaluate_started);
        let size = self.quality.render_size(&project.project().settings)?;
        renderer.set_texture_budget_bytes(self.quality.texture_budget_bytes);
        renderer.set_quality_controls(self.quality.max_filter_samples);
        let prepare = prepare_started.elapsed();
        let mut submit = FrameSubmitTimings::default();
        let attempt = renderer.render_frame_nv12_timed(
            size,
            &frame,
            frames,
            planes,
            self.encoding,
            &mut submit,
        )?;
        *timings = ExportStepTimings {
            evaluate,
            prepare,
            submit,
        };
        if !attempt.submitted {
            return Ok(ExportPlaneStep::Waiting {
                time,
                missing_sources: attempt.report.missing_sources,
            });
        }
        let index = self.completed;
        self.next_frame = self
            .next_frame
            .checked_add(1)
            .ok_or(EngineError::OutOfRange)?;
        self.completed += 1;
        Ok(ExportPlaneStep::Rendered { index, time })
    }

    /// Renders the next frame straight into caller-owned YUV420 planes on either renderer.
    ///
    /// The cursor advances as for [`Self::render_next`]; a waiting step writes nothing.
    /// `timings` records the whole draw as its submit span.
    ///
    /// # Errors
    /// Returns an engine error when evaluation or rendering fails, and
    /// [`EngineError::ExportProjectChanged`] for another snapshot.
    pub fn render_next_into_yuv420p<R: FrameRenderer + ?Sized>(
        &mut self,
        project: &EngineProject,
        renderer: &R,
        frames: &dyn FrameProvider,
        targets: &mut Yuv420pTargets<'_>,
        timings: Option<&mut ExportStepTimings>,
    ) -> Result<ExportPlaneStep, EngineError> {
        self.check(project)?;
        let Some(time) = self.pending_time() else {
            return Ok(ExportPlaneStep::Complete);
        };
        let evaluate_started = Instant::now();
        let frame = self.evaluate(project, time)?;
        crate::frame::check_frame_effects(renderer, &frame)?;
        let prepare_started = Instant::now();
        let evaluate = prepare_started.duration_since(evaluate_started);
        let size = self.quality.render_size(&project.project().settings)?;
        renderer.set_texture_budget_bytes(self.quality.texture_budget_bytes);
        renderer.set_quality_controls(self.quality.max_filter_samples);
        let draw_started = Instant::now();
        let prepare = draw_started.duration_since(prepare_started);
        let report =
            renderer.render_frame_into_yuv420p(size, &frame, frames, self.encoding, targets)?;
        if let Some(timings) = timings {
            *timings = ExportStepTimings {
                evaluate,
                prepare,
                submit: FrameSubmitTimings {
                    command_encode: draw_started.elapsed(),
                    ..FrameSubmitTimings::default()
                },
            };
        }
        if !report.is_complete() {
            return Ok(ExportPlaneStep::Waiting {
                time,
                missing_sources: report.missing_sources,
            });
        }
        let index = self.completed;
        self.next_frame = self
            .next_frame
            .checked_add(1)
            .ok_or(EngineError::OutOfRange)?;
        self.completed += 1;
        Ok(ExportPlaneStep::Rendered { index, time })
    }

    /// [`Self::render_next_into_yuv420p`] for this export's layout ([`Self::pixels`]), one buffer
    /// per plane in [`PixelLayout::planes`] order.
    ///
    /// # Errors
    /// As [`Self::render_next_into_yuv420p`].
    pub fn render_next_into_planes<R: FrameRenderer + ?Sized>(
        &mut self,
        project: &EngineProject,
        renderer: &R,
        frames: &dyn FrameProvider,
        targets: &mut [alpha2_render::PlaneTarget<'_>],
        timings: Option<&mut ExportStepTimings>,
    ) -> Result<ExportPlaneStep, EngineError> {
        if self.pixels.is_yuv420p() {
            let [y, u, v] = targets else {
                return Err(EngineError::Render(
                    alpha2_render::RenderError::TextureReadback(
                        alpha2_render::ReadbackFailure::Layout,
                    ),
                ));
            };
            let mut planes = Yuv420pTargets {
                y: y.reborrow(),
                u: u.reborrow(),
                v: v.reborrow(),
            };
            return self.render_next_into_yuv420p(project, renderer, frames, &mut planes, timings);
        }
        self.check(project)?;
        let Some(time) = self.pending_time() else {
            return Ok(ExportPlaneStep::Complete);
        };
        let evaluate_started = Instant::now();
        let frame = self.evaluate(project, time)?;
        crate::frame::check_frame_effects(renderer, &frame)?;
        let prepare_started = Instant::now();
        let evaluate = prepare_started.duration_since(evaluate_started);
        let size = self.quality.render_size(&project.project().settings)?;
        renderer.set_texture_budget_bytes(self.quality.texture_budget_bytes);
        renderer.set_quality_controls(self.quality.max_filter_samples);
        let draw_started = Instant::now();
        let prepare = draw_started.duration_since(prepare_started);
        let report = renderer.render_frame_into_planes(
            size,
            &frame,
            frames,
            self.encoding,
            self.pixels,
            targets,
        )?;
        if let Some(timings) = timings {
            *timings = ExportStepTimings {
                evaluate,
                prepare,
                submit: FrameSubmitTimings {
                    command_encode: draw_started.elapsed(),
                    ..FrameSubmitTimings::default()
                },
            };
        }
        if !report.is_complete() {
            return Ok(ExportPlaneStep::Waiting {
                time,
                missing_sources: report.missing_sources,
            });
        }
        let index = self.completed;
        self.next_frame = self
            .next_frame
            .checked_add(1)
            .ok_or(EngineError::OutOfRange)?;
        self.completed += 1;
        Ok(ExportPlaneStep::Rendered { index, time })
    }

    /// Renders the next frame and hands over its texture without readback or packing.
    ///
    /// The cursor advances exactly as it does for [`Self::render_next`].
    ///
    /// # Errors
    /// Returns an engine error when evaluation or rendering fails, and
    /// [`EngineError::ExportProjectChanged`] for another snapshot.
    pub fn render_next_texture<R: crate::FrameRenderer + ?Sized>(
        &mut self,
        project: &EngineProject,
        renderer: &R,
        frames: &dyn FrameProvider,
    ) -> Result<ExportTextureStep<R::Image>, EngineError> {
        self.check(project)?;
        let Some(time) = self.pending_time() else {
            return Ok(ExportTextureStep::Complete);
        };
        let frame = self.evaluate(project, time)?;
        crate::frame::check_frame_effects(renderer, &frame)?;
        let size = self.quality.render_size(&project.project().settings)?;
        renderer.set_texture_budget_bytes(self.quality.texture_budget_bytes);
        renderer.set_quality_controls(self.quality.max_filter_samples);
        let render = crate::FrameRenderer::render_frame(renderer, size, &frame, frames)?;
        let Some(texture) = render.texture else {
            return Ok(ExportTextureStep::Waiting {
                time,
                missing_sources: render.report.missing_sources,
            });
        };
        let index = self.completed;
        self.next_frame = self
            .next_frame
            .checked_add(1)
            .ok_or(EngineError::OutOfRange)?;
        self.completed += 1;
        Ok(ExportTextureStep::Rendered {
            index,
            time,
            texture,
        })
    }

    fn render_next_measured(
        &mut self,
        project: &EngineProject,
        renderer: &Renderer,
        frames: &dyn FrameProvider,
        timings: Option<&mut ExportStepTimings>,
    ) -> Result<ExportStep, EngineError> {
        self.check(project)?;
        let Some(time) = self.pending_time() else {
            return Ok(ExportStep::Complete);
        };
        let evaluate_started = timings.as_ref().map(|_| Instant::now());
        let frame = self.evaluate(project, time)?;
        crate::frame::check_frame_effects(renderer, &frame)?;
        let prepare_started = evaluate_started.map(|_| Instant::now());
        let evaluate = evaluate_started
            .zip(prepare_started)
            .map_or(Duration::ZERO, |(started, ended)| {
                ended.duration_since(started)
            });
        let size = self.quality.render_size(&project.project().settings)?;
        renderer.set_texture_budget_bytes(self.quality.texture_budget_bytes);
        renderer.set_quality_controls(self.quality.max_filter_samples);
        let prepare = prepare_started.map_or(Duration::ZERO, |started| started.elapsed());
        let attempt = match timings {
            Some(timings) => {
                let mut submit = FrameSubmitTimings::default();
                let attempt = if self.pixels.is_yuv420p() {
                    renderer.render_frame_yuv420p_timed(
                        size,
                        &frame,
                        frames,
                        self.encoding,
                        &mut submit,
                    )?
                } else {
                    renderer.render_frame_layout_readback(
                        size,
                        &frame,
                        frames,
                        self.encoding,
                        self.pixels,
                        Some(&mut submit),
                    )?
                };
                *timings = ExportStepTimings {
                    evaluate,
                    prepare,
                    submit,
                };
                attempt
            }
            None if self.pixels.is_yuv420p() => {
                renderer.render_frame_yuv420p(size, &frame, frames, self.encoding)?
            }
            None => renderer.render_frame_layout_readback(
                size,
                &frame,
                frames,
                self.encoding,
                self.pixels,
                None,
            )?,
        };
        let Some(readback) = attempt.readback else {
            return Ok(ExportStep::Waiting {
                time,
                missing_sources: attempt.report.missing_sources,
            });
        };
        self.rendered(time, readback)
    }

    /// Advances past the frame at `time`, whose `readback` was submitted.
    fn rendered(
        &mut self,
        time: MediaTime,
        readback: alpha2_render::Yuv420pReadback,
    ) -> Result<ExportStep, EngineError> {
        let index = self.completed;
        self.next_frame = self
            .next_frame
            .checked_add(1)
            .ok_or(EngineError::OutOfRange)?;
        self.completed += 1;
        Ok(ExportStep::Rendered {
            index,
            time,
            readback,
        })
    }
}

/// The project-rate samples an export's audio covers.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ExportAudioWindow {
    /// First sample, at the project sample rate.
    pub start_sample: i64,
    /// Sample count.
    pub frames: usize,
}

/// The audio samples an export over `range` writes: each end is the nearest sample, halves
/// rounding up.
///
/// Every host places export audio through this from [`Exporter::effective_range`], so audio
/// stays within half a sample of the video on every output path.
///
/// # Errors
/// Returns [`EngineError::OutOfRange`] when the range does not fit in
/// memory-addressable samples.
pub fn export_audio_window(
    range: TimeRange,
    sample_rate: u32,
) -> Result<ExportAudioWindow, EngineError> {
    let nearest = |ticks: i64| {
        let doubled =
            i128::from(ticks) * i128::from(sample_rate) * 2 + i128::from(TICKS_PER_SECOND);
        i64::try_from(doubled.div_euclid(i128::from(TICKS_PER_SECOND) * 2))
            .map_err(|_| EngineError::OutOfRange)
    };
    let start_sample = nearest(range.start().ticks())?;
    let end = nearest(range.end().ticks())?;
    let frames = end
        .checked_sub(start_sample)
        .and_then(|frames| usize::try_from(frames).ok())
        .ok_or(EngineError::OutOfRange)?;
    Ok(ExportAudioWindow {
        start_sample,
        frames,
    })
}

struct FrameSpan {
    next_frame: i64,
    end_frame: i64,
    total: u64,
}

impl FrameSpan {
    fn of(range: TimeRange, frame_rate: FrameRate) -> Result<Self, EngineError> {
        if range.is_empty() {
            return Err(EngineError::EmptyExportRange);
        }
        let next_frame = frame_rate
            .frame_at_or_before(range.start())
            .ok_or(EngineError::OutOfRange)?;
        let end_frame = first_frame_at_or_after(frame_rate, range.end())?;
        let count = end_frame
            .checked_sub(next_frame)
            .ok_or(EngineError::OutOfRange)?;
        let total = u64::try_from(count).map_err(|_| EngineError::OutOfRange)?;
        if total == 0 {
            return Err(EngineError::EmptyExportRange);
        }
        Ok(Self {
            next_frame,
            end_frame,
            total,
        })
    }

    fn effective_range(&self, frame_rate: FrameRate) -> Result<TimeRange, EngineError> {
        TimeRange::new(
            frame_rate
                .frame_start(self.next_frame)
                .ok_or(EngineError::OutOfRange)?,
            frame_rate
                .frame_start(self.end_frame)
                .ok_or(EngineError::OutOfRange)?,
        )
        .map_err(|_| EngineError::OutOfRange)
    }
}

/// [`Exporter::effective_range`] of an export of `range` at `frame_rate`, for an export that
/// draws no frame: the range its audio covers is the one it would cover with video.
///
/// # Errors
/// Returns [`EngineError::EmptyExportRange`] for a range that holds no frame, and
/// [`EngineError::OutOfRange`] on timeline overflow.
pub fn export_effective_range(
    range: TimeRange,
    frame_rate: FrameRate,
) -> Result<TimeRange, EngineError> {
    FrameSpan::of(range, frame_rate)?.effective_range(frame_rate)
}

fn first_frame_at_or_after(rate: FrameRate, time: MediaTime) -> Result<i64, EngineError> {
    let floor = rate
        .frame_at_or_before(time)
        .ok_or(EngineError::OutOfRange)?;
    let floor_time = rate.frame_start(floor).ok_or(EngineError::OutOfRange)?;
    if floor_time < time {
        floor.checked_add(1).ok_or(EngineError::OutOfRange)
    } else {
        Ok(floor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Player;
    use alpha2_model::{Project, ProjectId, ProjectSettings};

    fn snapshot(width: u32, height: u32) -> EngineProject {
        EngineProject::new(Project::new(
            ProjectId::new("export".to_owned()).expect("id"),
            "export",
            ProjectSettings::new(width, height, FrameRate::new(30, 1).expect("rate"), 48_000)
                .expect("settings"),
        ))
        .expect("valid project")
    }

    #[test]
    fn an_odd_4_2_0_output_is_refused_before_anything_is_encoded() {
        let range =
            TimeRange::new(MediaTime::ZERO, MediaTime::from_seconds(1)).expect("valid range");
        let rate = FrameRate::new(30, 1).expect("valid rate");
        for (size, suggested) in [((65, 49), (64, 48)), ((64, 49), (64, 48)), ((1, 3), (2, 2))] {
            let error = Exporter::new(
                &snapshot(size.0, size.1),
                range,
                rate,
                QualityProfile::export(),
                VideoCodec::H264,
            )
            .expect_err("odd output");
            assert_eq!(
                error,
                EngineError::OddExportDimensions {
                    width: size.0,
                    height: size.1,
                    suggested,
                }
            );
            assert!(
                error
                    .to_string()
                    .contains(&format!("{}x{}", suggested.0, suggested.1))
            );
        }
        assert!(
            Exporter::new(
                &snapshot(64, 48),
                range,
                rate,
                QualityProfile::export(),
                VideoCodec::H264
            )
            .is_ok()
        );
    }

    #[test]
    fn runners_expose_distinct_missing_frame_policies() {
        let rate = FrameRate::new(30, 1).expect("valid rate");
        let range =
            TimeRange::new(MediaTime::ZERO, MediaTime::from_seconds(1)).expect("valid range");
        let exporter = Exporter::new(
            &snapshot(16, 16),
            range,
            rate,
            QualityProfile::export(),
            VideoCodec::H264,
        )
        .expect("valid exporter");
        assert_eq!(
            Player::<alpha2_render::RenderedTexture>::default().missing_frame_policy(),
            MissingFramePolicy::HoldPrevious
        );
        assert_eq!(exporter.missing_frame_policy(), MissingFramePolicy::Wait);
    }

    #[test]
    fn frame_times_move_what_is_drawn_and_leave_the_output_on_its_grid() {
        let second = TICKS_PER_SECOND;
        let exporter = Exporter::new(
            &snapshot(16, 16),
            TimeRange::new(
                MediaTime::from_ticks(second),
                MediaTime::from_ticks(2 * second),
            )
            .expect("valid range"),
            FrameRate::new(4, 1).expect("valid rate"),
            QualityProfile::export(),
            VideoCodec::H264,
        )
        .expect("valid exporter");
        let times = |ticks: &[i64]| {
            ticks
                .iter()
                .copied()
                .map(MediaTime::from_ticks)
                .collect::<Arc<[_]>>()
        };
        for refused in [&[0, 10, 20][..], &[0, 10, 10, 20], &[0, 20, 10, 30]] {
            assert_eq!(
                exporter.clone().with_frame_times(times(refused)).err(),
                Some(EngineError::OutOfRange),
                "{refused:?}"
            );
        }
        let drawn = times(&[0, 10, 500, 90_000]);
        assert_eq!(exporter.drawn_range(), exporter.effective_range());
        let mut paced = exporter
            .with_frame_times(Arc::clone(&drawn))
            .expect("one time per frame");
        assert_eq!(
            paced.drawn_range(),
            TimeRange::new(MediaTime::ZERO, MediaTime::from_ticks(90_001)).expect("valid range")
        );
        assert_eq!(paced.upcoming_times(3).expect("times"), drawn[..3]);
        for (index, time) in (0..).zip(drawn.iter().copied()) {
            assert_eq!(paced.pending_time(), Some(time));
            assert_eq!(paced.take_next().expect("frame"), Some((index, time)));
            assert_eq!(
                paced.output_time(index).expect("output time").ticks(),
                i64::try_from(index).expect("index") * second / 4
            );
        }
        assert_eq!(paced.pending_time(), None);
        assert_eq!(paced.upcoming_times(3), Ok(Vec::new()));
    }

    #[test]
    fn schedule_uses_exact_rational_frame_boundaries() {
        let rate = FrameRate::new(30_000, 1_001).expect("valid rate");
        let start = rate.frame_start(10).expect("representable");
        let end = rate.frame_start(20).expect("representable");
        let exporter = Exporter::new(
            &snapshot(16, 16),
            TimeRange::new(start, end).expect("valid range"),
            rate,
            QualityProfile::export(),
            VideoCodec::H264,
        )
        .expect("valid exporter");
        assert_eq!(exporter.pending_time(), Some(start));
        assert_eq!(
            exporter.progress(),
            ExportProgress {
                completed: 0,
                total: 10,
            }
        );
    }

    #[test]
    fn schedule_includes_every_frame_intersecting_an_unaligned_range() {
        let rate = FrameRate::new(30, 1).expect("valid rate");
        let subframe = Exporter::new(
            &snapshot(16, 16),
            TimeRange::new(MediaTime(2_000), MediaTime(4_000)).expect("non-empty range"),
            rate,
            QualityProfile::export(),
            VideoCodec::H264,
        )
        .expect("one intersecting frame");
        assert_eq!(subframe.pending_time(), Some(MediaTime::ZERO));
        assert_eq!(subframe.progress().total, 1);

        let unaligned = Exporter::new(
            &snapshot(16, 16),
            TimeRange::new(MediaTime(2_000), MediaTime(6_000)).expect("non-empty range"),
            rate,
            QualityProfile::export(),
            VideoCodec::H264,
        )
        .expect("two intersecting frames");
        assert_eq!(unaligned.pending_time(), Some(MediaTime::ZERO));
        assert_eq!(unaligned.progress().total, 2);
        assert_eq!(
            unaligned.effective_range(),
            TimeRange::new(MediaTime::ZERO, MediaTime(8_000)).expect("frame grid")
        );
    }

    #[test]
    fn the_effective_range_without_an_exporter_is_the_exporters() {
        let rate = FrameRate::new(30_000, 1_001).expect("valid rate");
        let frame = |index| rate.frame_start(index).expect("representable").ticks();
        for (start, end) in [
            (0, 1),
            (frame(3), frame(9)),
            (frame(3) + 1, frame(9) - 1),
            (frame(4) - 1, frame(8) + 1),
        ] {
            let range = TimeRange::new(MediaTime(start), MediaTime(end)).expect("range");
            let exporter = Exporter::new(
                &snapshot(16, 16),
                range,
                rate,
                QualityProfile::export(),
                VideoCodec::H264,
            )
            .expect("exporter");
            assert_eq!(
                export_effective_range(range, rate),
                Ok(exporter.effective_range())
            );
        }
    }

    #[test]
    fn effective_range_is_the_request_widened_to_the_frame_grid() {
        let rate = FrameRate::new(30_000, 1_001).expect("valid rate");
        let frame = |index| rate.frame_start(index).expect("representable").ticks();
        for (start, end) in [
            (frame(3), frame(9)),
            (frame(3) + 1, frame(9) - 1),
            (frame(4) - 1, frame(8) + 1),
        ] {
            let exporter = Exporter::new(
                &snapshot(16, 16),
                TimeRange::new(MediaTime(start), MediaTime(end)).expect("non-empty range"),
                rate,
                QualityProfile::export(),
                VideoCodec::H264,
            )
            .expect("valid exporter");
            let effective = exporter.effective_range();
            assert_eq!(
                (effective.start(), effective.end()),
                (MediaTime(frame(3)), MediaTime(frame(9))),
                "{start}..{end}"
            );
            assert_eq!(exporter.pending_time(), Some(effective.start()));
        }
    }

    #[test]
    fn schedule_rejects_unbounded_frame_counts() {
        let rate = FrameRate::new(30, 1).expect("valid rate");
        let range = TimeRange::new(MediaTime::ZERO, MediaTime(i64::MAX)).expect("ordered range");
        assert!(matches!(
            Exporter::new(
                &snapshot(16, 16),
                range,
                rate,
                QualityProfile::export(),
                VideoCodec::H264
            ),
            Err(EngineError::ExportTooLarge { .. })
        ));
    }

    #[test]
    fn prefetch_reports_future_indices_without_advancing_the_cursor() {
        let rate = FrameRate::new(30, 1).expect("valid rate");
        let project = Project::new(
            ProjectId::new("prefetch").expect("project ID"),
            "prefetch",
            ProjectSettings::new(16, 16, rate, 48_000).expect("settings"),
        );
        let snapshot = EngineProject::new(project).expect("snapshot");
        let range =
            TimeRange::new(MediaTime::ZERO, MediaTime::from_seconds(1)).expect("non-empty range");
        let exporter = Exporter::new(
            &snapshot,
            range,
            rate,
            QualityProfile::export(),
            VideoCodec::H264,
        )
        .expect("valid exporter");

        let prefetched = exporter.prefetch_needs(&snapshot, 2).expect("prefetch");
        assert_eq!(
            prefetched
                .iter()
                .map(|frame| (frame.index, frame.time))
                .collect::<Vec<_>>(),
            vec![(0, MediaTime::ZERO), (1, MediaTime::from_ticks(4_000))]
        );
        assert!(prefetched.iter().all(|frame| frame.needs.is_empty()));
        assert_eq!(exporter.pending_time(), Some(MediaTime::ZERO));
        assert_eq!(exporter.progress().completed, 0);
    }

    #[test]
    fn upcoming_times_are_the_frames_the_cursor_reaches_next() {
        let rate = FrameRate::new(30, 1).expect("valid rate");
        let snapshot = snapshot(16, 16);
        // Three frames: 0, 1/30 s, and 2/30 s.
        let range = TimeRange::new(MediaTime::ZERO, MediaTime::from_ticks(12_000))
            .expect("non-empty range");
        let mut exporter = Exporter::new(
            &snapshot,
            range,
            rate,
            QualityProfile::export(),
            VideoCodec::H264,
        )
        .expect("valid exporter");
        let frame = MediaTime::from_ticks;
        assert_eq!(
            exporter.upcoming_times(2).expect("times"),
            vec![frame(0), frame(4_000)]
        );
        let (_, taken) = exporter.take_next().expect("take").expect("a frame");
        assert_eq!(taken, frame(0));
        // Fewer near the end; the cursor is not moved.
        assert_eq!(
            exporter.upcoming_times(5).expect("times"),
            vec![frame(4_000), frame(8_000)]
        );
        assert_eq!(exporter.pending_time(), Some(frame(4_000)));
        exporter.take_next().expect("take");
        exporter.take_next().expect("take");
        assert_eq!(exporter.upcoming_times(2).expect("times"), Vec::new());
    }

    #[test]
    fn a_whole_project_export_covers_its_caption_cues() {
        let project = |clips: &str| {
            let json = format!(
                r#"{{"schema_version": 1, "id": "p", "name": "p",
                  "settings": {{"width": 16, "height": 16, "frame_rate": {{"num": 30, "den": 1}}, "sample_rate": 48000}},
                  "sources": [{{"id": "v", "kind": "video", "locator": "v.mp4"}}],
                  "timeline": {{"tracks": [
                    {{"id": "t", "name": "T", "kind": "video", "clips": [{clips}]}},
                    {{"id": "c", "name": "C", "kind": "caption", "captions": {{"cues": [
                      {{"timeline_range": {{"start": 1080000, "end": 1440000}}, "text": "last line"}}]}}}}]}}}}"#
            );
            EngineProject::new(Project::from_json(&json).expect("valid")).expect("valid project")
        };
        let clip = r#"{"id": "a", "source_id": "v", "timeline_range": {"start": 0, "end": 1200000}, "source_range": {"start": 0, "end": 1200000}}"#;
        for snapshot in [project(clip), project("")] {
            let range = snapshot
                .project()
                .default_export_range()
                .expect("something is shown");
            assert_eq!((range.start().ticks(), range.end().ticks()), (0, 1_440_000));
            let exporter =
                Exporter::for_project(&snapshot, QualityProfile::export(), VideoCodec::H264)
                    .expect("an export of the whole project");
            assert_eq!(exporter.effective_range(), range);
        }
    }

    #[test]
    fn a_whole_project_export_starts_at_time_zero_as_the_hosts_do() {
        let json = r#"{"schema_version": 1, "id": "p", "name": "p",
          "settings": {"width": 16, "height": 16, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
          "sources": [],
          "timeline": {"tracks": [
            {"id": "c", "name": "C", "kind": "caption", "captions": {"cues": [
              {"timeline_range": {"start": 1080000, "end": 1440000}, "text": "last line"}]}}]}}"#;
        let snapshot =
            EngineProject::new(Project::from_json(json).expect("valid")).expect("valid project");
        let whole = snapshot
            .project()
            .default_export_range()
            .expect("something is shown");
        assert_eq!(whole.start(), MediaTime::ZERO);
        let exporter = Exporter::for_project(&snapshot, QualityProfile::export(), VideoCodec::H264)
            .expect("an export of the whole project");
        assert_eq!(exporter.effective_range(), whole);
    }
}
