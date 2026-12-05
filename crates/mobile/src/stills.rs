//! Frames of a project rendered to PNG files through the steps an export takes: the picture is
//! read before YUV conversion, with premultiplied alpha divided out for PNG.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use alpha2_engine::{EngineProject, ExportTextureStep, Exporter, FramesWithText, QualityProfile};
use alpha2_host_core::export::{FrameBudget, SourceFrameCache, StreamSources};
use alpha2_host_core::partial::{ExistingOutput, OutputTarget};
use alpha2_host_core::providers::ProviderMedia;
use alpha2_host_core::video_stream::{DecodePreference, VideoBackends};
use alpha2_media::CancelToken;
use alpha2_model::Project;
use alpha2_time::MediaTime;
use serde_json::{Value, json};

use crate::error::Alpha2Error;
use crate::export::{Drawing, failed, files_of, source_opener};
use crate::kept::KeptSlot;
use crate::session::{EngineConfig, LoadedFont, PauseGate, StillsRequest};

/// Bytes the open extension sources may hold while stills render.
const PROVIDER_SOURCE_BYTES: u64 = 256 << 20;

/// Renders `request`'s stills in time order, so every decoder only moves forward, and answers in
/// request order. Blocks while `gate` is closed.
pub(crate) fn render(
    request: &StillsRequest,
    gate: &PauseGate,
    (kept, config, fonts): (&KeptSlot, &EngineConfig, &[LoadedFont]),
    video: Option<Arc<dyn VideoBackends>>,
    preference: DecodePreference,
    budget: &FrameBudget,
) -> Result<Value, Alpha2Error> {
    let existing = if request.overwrite {
        ExistingOutput::Replace
    } else {
        ExistingOutput::Refuse
    };
    let mut order = (0..request.stills.len()).collect::<Vec<_>>();
    order.sort_by_key(|&index| (request.stills[index].time_ticks, index));
    let mut answers = vec![Value::Null; request.stills.len()];
    let times = order
        .into_iter()
        .map(|index| (index, request.stills[index].time_ticks));
    let drawn = render_each(
        request,
        (gate, &CancelToken::default()),
        (kept, config, fonts),
        (video, preference),
        budget,
        times,
        |index, frame| {
            let (frame_time, size, pixels) = frame?;
            let still = &request.stills[index];
            alpha2_host_core::write_png(
                OutputTarget {
                    path: PathBuf::from(&still.output_path),
                    existing,
                },
                size.width,
                size.height,
                &alpha2_host_core::tools::unpremultiplied(pixels),
            )
            .map_err(Alpha2Error::from)?;
            answers[index] = json!({
                "output": still.output_path,
                "frameTime": frame_time.ticks(),
                "width": size.width,
                "height": size.height,
            });
            Ok(())
        },
    )?;
    Ok(json!({
        "stills": answers,
        "renderer": drawn.renderer,
        "gpuUnavailable": drawn.gpu_unavailable,
    }))
}

/// What drew a run of frames.
pub(crate) struct Drawn {
    pub renderer: &'static str,
    /// Why no GPU drew, when one was allowed and none could be used.
    pub gpu_unavailable: Option<String>,
    /// How long opening the kept renderer took, when this run opened it.
    pub opened_in: Option<std::time::Duration>,
}

/// A drawn frame's time, size and premultiplied RGBA8 pixels, or why it could not be drawn.
pub(crate) type Frame = Result<(MediaTime, alpha2_render::RenderSize, Vec<u8>), Alpha2Error>;

/// Renders the project's frame at each `(key, time)` of `times`, in that order, through the steps
/// an export takes on the session's kept renderer, at `request.size` when set, and hands `sink`
/// each key with its [`Frame`]; a frame that fails goes to `sink` too, and the run stops only when
/// `sink` returns an error. `request.stills` is not read. Waits for another job that holds the
/// renderer, while `gate` is closed before it opens the GPU and before each still, and stops with
/// [`Alpha2Error::Aborted`] once `cancel` is set.
pub(crate) fn render_each(
    request: &StillsRequest,
    (gate, cancel): (&PauseGate, &CancelToken),
    (kept, config, fonts): (&KeptSlot, &EngineConfig, &[LoadedFont]),
    (video, preference): (Option<Arc<dyn VideoBackends>>, DecodePreference),
    budget: &FrameBudget,
    times: impl IntoIterator<Item = (usize, i64)>,
    mut sink: impl FnMut(usize, Frame) -> Result<(), Alpha2Error>,
) -> Result<Drawn, Alpha2Error> {
    let effects = crate::effects::EffectSet::parse(request.effects_json.as_deref())?;
    let mut project = Project::from_json(&request.project_json)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    if let Some(size) = request.size {
        project.settings.width = size.width;
        project.settings.height = size.height;
    }
    let snapshot = EngineProject::new(project.clone())
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    let settings = &project.settings;
    let size = QualityProfile::export()
        .render_size(settings)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    let color = alpha2_engine::color_policy(&settings.color);
    let assets = request
        .assets
        .iter()
        .map(|(id, path)| (id.clone(), PathBuf::from(path)))
        .collect::<HashMap<_, _>>();
    let held = || {
        gate.wait(cancel);
        if cancel.is_cancelled() {
            Err(Alpha2Error::Aborted)
        } else {
            Ok(())
        }
    };
    kept.with((gate, cancel), config, |kept| {
        kept.prepare((&project, &snapshot), &assets, effects)?;
        let opened_in = kept.opened_for_this_job();
        let drawing = &kept.drawing;
        let mut texts = crate::export::text_textures(fonts)?;
        let providers = Arc::new(ProviderMedia::new(
            &project,
            files_of(&request.assets, &request.frames, &request.resources, fonts),
            (size.width, size.height),
            PROVIDER_SOURCE_BYTES,
        ));
        let gpu_frames = drawing.gpu_frames();
        let video = gpu_frames.map_or(video, |frames| Some(Arc::clone(&frames.decoders)));
        let mut sources =
            StreamSources::new(source_opener(&project, assets.clone(), video, preference))
                .with_providers(providers);
        if let Some(frames) = gpu_frames {
            sources = sources.with_surface_import(Arc::clone(&frames.import));
        }
        let mut cache = SourceFrameCache::for_renderer(drawing.as_export(), budget.bytes());
        for (step, (key, time)) in times.into_iter().enumerate() {
            held()?;
            let frame = frame_at(
                (&snapshot, request.alpha),
                drawing,
                (size, color),
                (&mut cache, &mut sources, &mut texts),
                budget,
                (step as u64, time, cancel),
            );
            cache.unpin();
            if frame.is_err() && cancel.is_cancelled() {
                return Err(Alpha2Error::Aborted);
            }
            sink(key, frame)?;
        }
        Ok(Drawn {
            renderer: drawing.name(),
            gpu_unavailable: drawing.gpu_unavailable().map(str::to_owned),
            opened_in,
        })
    })
}

/// The frame at `time` drawn through the steps an export takes, as the `step`th of a run.
fn frame_at(
    (snapshot, alpha): (&EngineProject, bool),
    drawing: &Drawing,
    (size, color): (alpha2_render::RenderSize, alpha2_render::ColorPolicy),
    (cache, sources, texts): (
        &mut SourceFrameCache,
        &mut dyn alpha2_host_core::export::SourceFrames,
        &mut alpha2_engine::TextTextures,
    ),
    budget: &FrameBudget,
    (step, time, cancel): (u64, i64, &CancelToken),
) -> Frame {
    let mut exporter = Exporter::still(
        snapshot,
        MediaTime::from_ticks(time),
        snapshot.project().settings.frame_rate,
        QualityProfile::export(),
    )
    .map_err(|error| Alpha2Error::invalid(error.to_string()))?
    .with_background(!alpha);
    let frame_time = exporter
        .pending_time()
        .ok_or_else(|| failed("RENDER_FAILED", "a still has no frame"))?;
    let needs = exporter
        .prefetch_needs(snapshot, 1)
        .map_err(|error| failed("RENDER_FAILED", error.to_string()))?;
    let needs = needs.first().map_or(&[][..], |frame| &frame.needs[..]);
    cache.follow(budget, sources.held_bytes());
    cache
        .fill(
            drawing.as_export(),
            size,
            color,
            (step, needs),
            sources,
            cancel,
        )
        .map_err(|error| failed("SOURCE_FAILED", error.to_string()))?;
    let pixels = draw(
        drawing,
        &mut exporter,
        snapshot,
        texts,
        cache,
        (frame_time, size),
    )?;
    Ok((frame_time, size, pixels))
}

/// The still `exporter` stands at, drawn and read back as premultiplied RGBA8.
fn draw(
    drawing: &Drawing,
    exporter: &mut Exporter,
    snapshot: &EngineProject,
    texts: &mut alpha2_engine::TextTextures,
    cache: &SourceFrameCache,
    (time, size): (MediaTime, alpha2_render::RenderSize),
) -> Result<Vec<u8>, Alpha2Error> {
    let text_failed =
        |error: alpha2_engine::EngineError| failed("RENDER_FAILED", error.to_string());
    match drawing {
        Drawing::Gpu(renderer, _) => {
            texts
                .prepare_at(&**renderer, snapshot, time, size)
                .map_err(text_failed)?;
            let frames = FramesWithText::new(cache.provider(), texts);
            let texture = rendered(exporter.render_next_texture(snapshot, &**renderer, &frames))?;
            renderer
                .read_rgba8(&texture)
                .map_err(|error| failed("RENDER_FAILED", error.to_string()))
        }
        Drawing::Cpu(renderer, _) => {
            texts
                .prepare_at(&**renderer, snapshot, time, size)
                .map_err(text_failed)?;
            let frames = FramesWithText::new(cache.provider(), texts);
            Ok(
                rendered(exporter.render_next_texture(snapshot, &**renderer, &frames))?
                    .read_rgba8(),
            )
        }
    }
}

fn rendered<I>(
    step: Result<ExportTextureStep<I>, alpha2_engine::EngineError>,
) -> Result<I, Alpha2Error> {
    match step.map_err(|error| failed("RENDER_FAILED", error.to_string()))? {
        ExportTextureStep::Rendered { texture, .. } => Ok(texture),
        ExportTextureStep::Waiting {
            missing_sources, ..
        } => Err(failed(
            "MISSING_INPUT",
            format!("the still is missing sources: {missing_sources:?}"),
        )),
        ExportTextureStep::Complete => Err(failed("RENDER_FAILED", "a still rendered no frame")),
    }
}
