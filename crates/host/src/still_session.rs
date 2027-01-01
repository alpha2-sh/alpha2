//! Pictures of a project drawn one after another over decoders that stay open between them.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::PoisonError;
use std::time::{Duration, Instant};

use alpha2_engine::{
    EngineProject, ExportFrameNeeds, ExportTextureStep, Exporter, FrameProvider, FramesWithText,
    QualityProfile,
};
use alpha2_host_pipeline::export::result_cache_bytes;
use alpha2_media::PixelLayout;
use alpha2_model::ValidProject;
use alpha2_render::RenderSize;
use alpha2_time::{FrameRate, MediaTime, TimeRange};

use crate::WORKER_RETRY_INTERVAL;
use crate::cover_check::{CoverInputs, RefutedCover};
use crate::cpu_frames::NativeCpuFrames;
use crate::decode::{
    Acceptance, DecodeCursorKey, DecodeScheduler, DecodeWorker, DecodedFrameSet, REVERSE_RUN_FRAMES,
};
use crate::encode::PipelineFailure;
use crate::error::HostPipelineError;
use crate::export_decode::{DecodeSourcePlan, ExportDecodePlan};
use crate::frames::NativeGpuFrames;
use crate::host::Host;
use crate::metrics::ExportMetrics;
use crate::protocol::EffectRequest;
use crate::renderer_backend::RendererBackend;
use crate::request_project::RequestProject;
use crate::termination::ExportCancel;

pub(crate) struct StillInputs<'a> {
    pub project: RequestProject,
    pub assets: &'a HashMap<String, alpha2_host_media::remote::SourceLocation>,
    pub effect_assets: &'a HashMap<String, PathBuf>,
    pub effects: Vec<EffectRequest>,
    pub alpha: bool,
}

pub(crate) enum StillTimes<'a> {
    Listed(&'a [MediaTime]),
    Passes { range: TimeRange, rate: FrameRate },
}

pub(crate) struct StillPixels {
    pub time: MediaTime,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct StillTimings {
    pub decode: Duration,
    pub render: Duration,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PassDirection {
    Forward,
    Backward,
}

#[derive(Eq, PartialEq)]
enum Supply {
    Complete,
    CoverRefuted,
}

struct Passes {
    range: TimeRange,
    rate: FrameRate,
    last: Option<MediaTime>,
    direction: PassDirection,
}

pub(crate) struct StillSession {
    project: ValidProject,
    snapshot: EngineProject,
    size: RenderSize,
    alpha: bool,
    gpu_frames: NativeGpuFrames,
    cpu_frames: NativeCpuFrames,
    worker: DecodeWorker,
    scheduler: DecodeScheduler,
    passes: Option<Passes>,
    assets: HashMap<String, alpha2_host_media::remote::SourceLocation>,
    decode_sources: DecodeSourcePlan,
    listed: Vec<MediaTime>,
    failure: PipelineFailure,
    cancel: ExportCancel,
    pub metrics: ExportMetrics,
    pub timings: StillTimings,
}

fn still_exporter(
    snapshot: &EngineProject,
    rate: FrameRate,
    time: MediaTime,
    alpha: bool,
) -> Result<Exporter, HostPipelineError> {
    Exporter::still(snapshot, time, rate, QualityProfile::export())
        .map(|exporter| exporter.with_background(!alpha))
        .map_err(HostPipelineError::from_error)
}

impl StillSession {
    pub(crate) fn open(
        host: &mut Host,
        inputs: StillInputs<'_>,
        times: &StillTimes<'_>,
    ) -> Result<Self, HostPipelineError> {
        let StillInputs {
            project,
            assets,
            effect_assets,
            effects,
            alpha,
        } = inputs;
        let (project, snapshot) = host.prepare(project, effect_assets, effects)?;
        let size = RenderSize::new(project.settings.width, project.settings.height)
            .map_err(HostPipelineError::from_error)?;
        let rate = project.settings.frame_rate;
        let range = drawn_range(&snapshot, rate, times)?;
        host.reserve_result_cache(result_cache_bytes(
            size,
            host.renderer.intermediate_format(),
        ));
        let cancel = crate::termination::export_cancel();
        let providers = host.export_providers(&snapshot, size);
        let mut decode_sources =
            host.decode_sources(&snapshot, assets, range, true, grid_times(rate, times))?;
        host.admit_render(&mut decode_sources, (size, PixelLayout::YUV420P))?;
        let plan = ExportDecodePlan::new(
            host.export_codec_split(&decode_sources, (false, None)),
            providers,
        );
        let failure = PipelineFailure::default();
        let worker = DecodeWorker::spawn(
            &project,
            assets,
            &host.decode_worker_config(&plan),
            cancel.clone(),
            failure.clone(),
        )?;
        let gpu_frames = host.export_gpu_frames(size, &snapshot);
        let mut cpu_frames = NativeCpuFrames::new(size, host.cache_scope);
        cpu_frames.color = gpu_frames.color;
        cpu_frames.reductions = gpu_frames.reductions.clone();
        let (passes, listed) = match *times {
            StillTimes::Listed(times) => (None, times.to_vec()),
            StillTimes::Passes { range, rate } => (
                Some(Passes {
                    range,
                    rate,
                    last: None,
                    direction: PassDirection::Forward,
                }),
                Vec::new(),
            ),
        };
        Ok(Self {
            scheduler: DecodeScheduler::new(1, &project),
            passes,
            assets: assets.clone(),
            decode_sources,
            listed,
            project,
            snapshot,
            size,
            alpha,
            cancel,
            failure,
            worker,
            gpu_frames,
            cpu_frames,
            metrics: ExportMetrics {
                hardware_fallbacks: plan.hardware_fallbacks.clone(),
                ..ExportMetrics::default()
            },
            timings: StillTimings::default(),
        })
    }

    pub(crate) fn frame(
        &mut self,
        host: &Host,
        time: MediaTime,
    ) -> Result<StillPixels, HostPipelineError> {
        self.check_cancel()?;
        let mut exporter = still_exporter(
            &self.snapshot,
            self.project.settings.frame_rate,
            time,
            self.alpha,
        )?;
        let frame_time = exporter
            .pending_time()
            .ok_or_else(|| HostPipelineError::new("a still has no frame"))?;
        let decode_started = Instant::now();
        let coming = self.coming(time);
        while self.supply(host, frame_time, &coming)? == Supply::CoverRefuted {}
        self.timings.decode += decode_started.elapsed();
        let render_started = Instant::now();
        let pixels = self.draw(host, &mut exporter, frame_time)?;
        let rgba = alpha2_host_media::tools::unpremultiplied(pixels);
        self.timings.render += render_started.elapsed();
        Ok(StillPixels {
            time: frame_time,
            width: self.size.width,
            height: self.size.height,
            rgba,
        })
    }

    fn supply(
        &mut self,
        host: &Host,
        time: MediaTime,
        coming: &[MediaTime],
    ) -> Result<Supply, HostPipelineError> {
        let index = self.scheduler.next_index;
        let wanted = self.needs(index, time)?;
        let reverse_runs = self.reverse_runs(&wanted, coming)?;
        self.scheduler
            .send_frame(wanted, reverse_runs, &self.worker, &mut self.metrics)?;
        let decoded = loop {
            if let Some(decoded) = self.worker.result_timeout(WORKER_RETRY_INTERVAL)? {
                break decoded;
            }
            self.check_cancel()?;
        };
        self.metrics.record_decoded(&decoded);
        host.refuse_software_frames(&self.metrics)?;
        if let Acceptance::Refuted(source) = self.scheduler.accept(&decoded, index)? {
            let times = match &self.passes {
                Some(passes) => StillTimes::Passes {
                    range: passes.range,
                    rate: passes.rate,
                },
                None => StillTimes::Listed(&self.listed),
            };
            host.uncover(
                RefutedCover { source, decoded },
                &CoverInputs {
                    assets: &self.assets,
                    sources: &self.decode_sources,
                    worker: &self.worker,
                },
                &mut self.snapshot,
                &mut self.scheduler,
                grid_times(self.project.settings.frame_rate, &times),
                &mut self.metrics,
            )?;
            return Ok(Supply::CoverRefuted);
        }
        let bytes = decoded.bytes;
        let installed = self.install(host, decoded);
        self.worker.release(bytes);
        installed.map(|()| Supply::Complete)
    }

    fn coming(&mut self, asked: MediaTime) -> Vec<MediaTime> {
        let Some(passes) = &mut self.passes else {
            return Vec::new();
        };
        let direction = match passes.last.replace(asked) {
            Some(last) if asked < last => PassDirection::Backward,
            _ => PassDirection::Forward,
        };
        if std::mem::replace(&mut passes.direction, direction) != direction {
            self.scheduler.planned_runs.clear();
        }
        passes.coming(asked, direction)
    }

    fn needs(&self, index: u64, time: MediaTime) -> Result<ExportFrameNeeds, HostPipelineError> {
        let mut needs = self
            .snapshot
            .frame_needs(time)
            .map_err(HostPipelineError::from_error)?;
        self.scheduler.keep_visual(&mut needs);
        Ok(ExportFrameNeeds { index, time, needs })
    }

    fn reverse_runs(
        &mut self,
        wanted: &ExportFrameNeeds,
        coming: &[MediaTime],
    ) -> Result<HashMap<DecodeCursorKey, Vec<MediaTime>>, HostPipelineError> {
        if self.passes.is_none() {
            return Ok(HashMap::new());
        }
        let frame_rate = self.project.settings.frame_rate;
        let snapshot = &self.snapshot;
        let runs = self.scheduler.plan_backward_runs(
            std::slice::from_ref(wanted),
            0,
            &mut None,
            || {
                coming
                    .iter()
                    .zip(wanted.index..)
                    .map(|(&time, index)| {
                        let time = frame_rate
                            .frame_at_or_before(time)
                            .and_then(|frame| frame_rate.frame_start(frame))
                            .unwrap_or(time);
                        let needs = snapshot.frame_needs(time)?;
                        Ok(ExportFrameNeeds { index, time, needs })
                    })
                    .collect::<Result<_, alpha2_engine::EngineError>>()
                    .map_err(HostPipelineError::from_error)
            },
        )?;
        self.scheduler.note_cursors(wanted);
        Ok(runs)
    }

    fn install(&mut self, host: &Host, decoded: DecodedFrameSet) -> Result<(), HostPipelineError> {
        match &host.renderer {
            RendererBackend::Gpu(renderer) => {
                self.gpu_frames.install(renderer, decoded).map(|_| ())
            }
            RendererBackend::Cpu(renderer) => {
                self.cpu_frames.install(renderer, decoded).map(|_| ())
            }
        }
    }

    fn draw(
        &self,
        host: &Host,
        exporter: &mut Exporter,
        time: MediaTime,
    ) -> Result<Vec<u8>, HostPipelineError> {
        let mut texts = host.texts.lock().unwrap_or_else(PoisonError::into_inner);
        texts
            .prepare_at_until(
                host.renderer.text_upload(),
                &self.snapshot,
                time,
                self.size,
                &self.cancel,
            )
            .map_err(HostPipelineError::from_error)?;
        let supply: &dyn FrameProvider = if host.renderer.cpu().is_some() {
            &self.cpu_frames
        } else {
            &self.gpu_frames
        };
        let frames = FramesWithText::new(supply, &texts).with_stop(&self.cancel);
        match &host.renderer {
            RendererBackend::Gpu(renderer) => {
                renderer
                    .check_rgba8_readback(self.size)
                    .map_err(HostPipelineError::from_error)?;
                let texture =
                    rendered(exporter.render_next_texture(&self.snapshot, &**renderer, &frames))?;
                renderer
                    .read_rgba8(&texture)
                    .map_err(HostPipelineError::from_error)
            }
            RendererBackend::Cpu(renderer) => {
                Ok(
                    rendered(exporter.render_next_texture(&self.snapshot, &**renderer, &frames))?
                        .read_rgba8(),
                )
            }
        }
    }

    pub(crate) fn finish(mut self) -> Result<(), HostPipelineError> {
        self.check_cancel()?;
        self.worker.finish()
    }

    fn check_cancel(&self) -> Result<(), HostPipelineError> {
        if self.cancel.is_cancelled() {
            Err(self
                .failure
                .cause_or(HostPipelineError::cancelled("the still was cancelled")))
        } else {
            Ok(())
        }
    }
}

impl Passes {
    fn coming(&self, time: MediaTime, direction: PassDirection) -> Vec<MediaTime> {
        let step = match direction {
            PassDirection::Forward => 1,
            PassDirection::Backward => -1,
        };
        std::iter::successors(self.rate.frame_at_or_before(time), |frame| {
            frame.checked_add(step)
        })
        .take(REVERSE_RUN_FRAMES as usize)
        .map_while(|frame| self.rate.frame_start(frame))
        .take_while(|at| *at == time || (*at >= self.range.start() && *at < self.range.end()))
        .collect()
    }
}

fn drawn_range(
    snapshot: &EngineProject,
    rate: FrameRate,
    times: &StillTimes<'_>,
) -> Result<TimeRange, HostPipelineError> {
    let held =
        |time| still_exporter(snapshot, rate, time, true).map(|still| still.effective_range());
    let (first, last) = match *times {
        StillTimes::Listed(times) => {
            let mut frames = times.iter().map(|&time| held(time));
            let first = frames
                .next()
                .ok_or_else(|| HostPipelineError::new("a still session without times"))??;
            frames.try_fold((first, first), |(first, last), frame| {
                let frame = frame?;
                Ok::<_, HostPipelineError>((
                    if frame.start() < first.start() {
                        frame
                    } else {
                        first
                    },
                    if frame.start() > last.start() {
                        frame
                    } else {
                        last
                    },
                ))
            })?
        }
        StillTimes::Passes { range, .. } => {
            let end = MediaTime::from_ticks(range.end().ticks().saturating_sub(1));
            (held(range.start())?, held(end.max(range.start()))?)
        }
    };
    TimeRange::new(first.start(), last.end()).map_err(HostPipelineError::from_error)
}

fn grid_times<'a>(
    rate: FrameRate,
    times: &StillTimes<'a>,
) -> Box<dyn Iterator<Item = MediaTime> + 'a> {
    match *times {
        StillTimes::Listed(times) => {
            let mut frames = times
                .iter()
                .filter_map(|&time| rate.frame_start(rate.frame_at_or_before(time)?))
                .collect::<Vec<_>>();
            frames.sort_unstable();
            Box::new(frames.into_iter())
        }
        StillTimes::Passes { range, rate: drawn } => Box::new(
            (drawn.frame_at_or_before(range.start()).unwrap_or(i64::MAX)..i64::MAX)
                .map_while(move |frame| drawn.frame_start(frame))
                .take_while(move |time| *time < range.end())
                .filter_map(move |time| rate.frame_start(rate.frame_at_or_before(time)?)),
        ),
    }
}

fn rendered<I>(
    step: Result<ExportTextureStep<I>, alpha2_engine::EngineError>,
) -> Result<I, HostPipelineError> {
    match step.map_err(HostPipelineError::from_error)? {
        ExportTextureStep::Rendered { texture, .. } => Ok(texture),
        ExportTextureStep::Waiting {
            missing_sources, ..
        } => Err(HostPipelineError::missing_input(format!(
            "the still is missing sources: {missing_sources:?}"
        ))),
        ExportTextureStep::Complete => Err(HostPipelineError::new("a still rendered no frame")),
    }
}
