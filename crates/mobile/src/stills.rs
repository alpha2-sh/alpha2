//! Frames of a project rendered to PNG files through the steps an export takes: the picture is
//! read before YUV conversion, with premultiplied alpha divided out for PNG.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use alpha2_engine::{
    EngineProject, ErrorCode, ExportTextureStep, Exporter, FramesWithText, QualityProfile,
};
use alpha2_host_media::partial::{ExistingOutput, OutputTarget};
use alpha2_host_media::video_stream::{DecodePreference, VideoBackends};
use alpha2_host_pipeline::export::{FrameBudget, SourceFrameCache, StreamSources};
use alpha2_media::CancelToken;
use alpha2_model::ValidProject;
use alpha2_time::MediaTime;
use serde_json::{Value, json};

use crate::error::Alpha2Error;
use crate::export::{Drawing, failed, files_of, source_opener};
use crate::handover::Put;
use crate::inputs::Reads;
use crate::kept::KeptSlot;
use crate::notes::DrawNotes;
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
        |index, frame, _| {
            let (frame_time, size, pixels) = frame?;
            let still = &request.stills[index];
            alpha2_host_media::write_png(
                OutputTarget {
                    path: PathBuf::from(&still.output_path),
                    existing,
                },
                size.width,
                size.height,
                &alpha2_host_media::tools::unpremultiplied(pixels),
            )
            .map_err(Alpha2Error::from)?;
            answers[index] = json!({
                "output": still.output_path,
                "frameTime": frame_time.ticks(),
                "width": size.width,
                "height": size.height,
            });
            Ok(Put::Taken)
        },
    )?;
    let mut answer = json!({
        "stills": answers,
        "renderer": drawn.renderer,
        "gpuUnavailable": drawn.gpu_unavailable,
    });
    drawn.notes.write_into(&mut answer);
    Ok(answer)
}

pub(crate) struct Drawn {
    pub renderer: &'static str,
    pub gpu_unavailable: Option<String>,
    pub opened_in: Option<std::time::Duration>,
    pub notes: DrawNotes,
}

pub(crate) type Frame = Result<(MediaTime, alpha2_render::RenderSize, Vec<u8>), Alpha2Error>;

fn paths(files: &HashMap<String, String>) -> HashMap<String, PathBuf> {
    files
        .iter()
        .map(|(id, path)| (id.clone(), PathBuf::from(path)))
        .collect()
}

fn projects(request: &StillsRequest) -> Result<(ValidProject, EngineProject), Alpha2Error> {
    let project = ValidProject::from_json_with(&request.project_json, |project| {
        if let Some(size) = &request.size {
            project.settings.width = size.width;
            project.settings.height = size.height;
        }
    })
    .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    request.inputs().require(
        &project,
        Reads {
            pictures: true,
            ..Reads::default()
        },
    )?;
    let snapshot = EngineProject::of_valid(project.clone())
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    Ok((project, snapshot))
}

pub(crate) fn render_each(
    request: &StillsRequest,
    (gate, cancel): (&PauseGate, &CancelToken),
    (kept_slot, config, fonts): (&KeptSlot, &EngineConfig, &[LoadedFont]),
    (video, preference): (Option<Arc<dyn VideoBackends>>, DecodePreference),
    budget: &FrameBudget,
    times: impl IntoIterator<Item = (usize, i64)>,
    mut sink: impl FnMut(usize, Frame, &dyn Fn() -> bool) -> Result<Put<Frame>, Alpha2Error>,
) -> Result<Drawn, Alpha2Error> {
    let effects = crate::effects::EffectSet::parse(request.effects_json.as_deref())?;
    let (project, mut snapshot) = projects(request)?;
    let settings = &project.settings;
    let size = QualityProfile::export()
        .render_size(settings)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    let color = alpha2_engine::color_policy(&settings.color);
    let assets = paths(&request.assets);
    let effect_assets = paths(&request.effect_assets);
    let kept_peak = snapshot.timeline_range().map_or(0, |range| {
        alpha2_host_pipeline::cursor::visual_decode_reads(&snapshot, range).kept_peak
    });
    let mut pending = times.into_iter();
    let mut retry = None;
    let mut undelivered = None;
    let mut step = 0u64;
    let mut opened_in = None;
    let mut opaque = crate::covers::OpaqueFiles::default();
    let mut replaced_device = false;
    let mut notes = DrawNotes::default();
    loop {
        let drawn = kept_slot.with((gate, cancel), config, |kept| {
            let prepared = kept.prepare((&project, &snapshot), &effect_assets, effects.clone());
            if prepared.is_err() && !replaced_device && kept.lost() {
                replaced_device = true;
                return Ok(None);
            }
            prepared?;
            if opened_in.is_none() {
                opened_in = kept.opened_for_this_job();
            }
            let drawing = &kept.drawing;
            let mut texts = crate::export::text_textures(fonts)?;
            let providers = notes.provider_media(
                &snapshot,
                files_of(&request.assets, &request.frames, &request.resources, fonts),
                (size.width, size.height),
                PROVIDER_SOURCE_BYTES,
            );
            providers.share_budget(kept_peak);
            let gpu_frames = drawing.gpu_frames();
            let video = gpu_frames.map_or_else(
                || video.clone(),
                |frames| Some(Arc::clone(&frames.decoders)),
            );
            let mut sources =
                StreamSources::new(source_opener(&project, assets.clone(), video, preference))
                    .with_providers(providers);
            if let Some(frames) = gpu_frames {
                sources = sources.with_surface_import(Arc::clone(&frames.import));
            }
            let mut cache = SourceFrameCache::for_renderer(drawing.as_export(), budget.bytes());
            while let Some((key, time)) = retry.take().or_else(|| pending.next()) {
                if cancel.is_cancelled() {
                    return Err(Alpha2Error::Aborted);
                }
                if gate.is_paused() {
                    retry = Some((key, time));
                    return Ok(None);
                }
                let frame = frame_at(
                    (&mut snapshot, request.alpha),
                    (&mut opaque, &assets),
                    drawing,
                    (size, color),
                    (&mut cache, &mut sources, &mut texts),
                    budget,
                    (step, time, cancel),
                );
                step += 1;
                cache.unpin();
                notes.drew(sources.dropped_layers(), &texts);
                if frame.is_err() && cancel.is_cancelled() {
                    return Err(Alpha2Error::Aborted);
                }
                if frame.is_err() && !replaced_device && kept.lost() {
                    replaced_device = true;
                    retry = Some((key, time));
                    return Ok(None);
                }
                let gives_way = || gate.is_paused() || kept_slot.is_wanted();
                if let Put::Back(frame) = sink(key, frame, &gives_way)? {
                    undelivered = Some((key, frame));
                    return Ok(None);
                }
            }
            Ok(Some(Drawn {
                renderer: drawing.name(),
                gpu_unavailable: drawing.gpu_unavailable().map(str::to_owned),
                opened_in,
                notes: std::mem::take(&mut notes),
            }))
        })?;
        if let Some(drawn) = drawn {
            return Ok(drawn);
        }
        if let Some((key, frame)) = undelivered.take() {
            sink(key, frame, &|| false)?;
        }
    }
}

fn frame_at(
    (snapshot, alpha): (&mut EngineProject, bool),
    (opaque, assets): (&mut crate::covers::OpaqueFiles, &HashMap<String, PathBuf>),
    drawing: &Drawing,
    (size, color): (alpha2_render::RenderSize, alpha2_render::ColorPolicy),
    (cache, sources, texts): (
        &mut SourceFrameCache,
        &mut dyn alpha2_host_pipeline::export::SourceFrames,
        &mut alpha2_engine::TextTextures,
    ),
    budget: &FrameBudget,
    (step, time, cancel): (u64, i64, &CancelToken),
) -> Frame {
    opaque.state_at(time, snapshot, assets, cancel);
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
        .ok_or_else(|| failed("INTERNAL", "a still has no frame"))?;
    cache.follow(budget, sources.held_bytes());
    drawing.as_export().keep_pictures(budget, size);
    loop {
        let needs = exporter
            .prefetch_needs(snapshot, 1)
            .map_err(|error| failed(error.code().as_str(), error.to_string()))?;
        let needs = needs.first().map_or(&[][..], |frame| &frame.needs[..]);
        cache
            .fill(
                drawing.as_export(),
                size,
                color,
                (step, needs),
                sources,
                cancel,
            )
            .map_err(crate::export::export_error_to_alpha2)?;
        let Some(source) = cache.refuted_cover(snapshot, needs) else {
            break;
        };
        opaque.withdraw(&source, snapshot, assets);
    }
    let pixels = draw(
        drawing,
        &mut exporter,
        snapshot,
        texts,
        cache,
        (frame_time, size, cancel),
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
    (time, size, cancel): (MediaTime, alpha2_render::RenderSize, &CancelToken),
) -> Result<Vec<u8>, Alpha2Error> {
    match drawing {
        Drawing::Gpu(renderer, _) => {
            texts
                .prepare_at_until(&**renderer, snapshot, time, size, cancel)
                .map_err(drawing_failed)?;
            let frames = FramesWithText::new(cache.provider(), texts).with_stop(cancel);
            let read_failed = |error: alpha2_render::RenderError| {
                failed(
                    ErrorCode::of(&error).map_or("ALPHA2_ERROR", ErrorCode::as_str),
                    error.to_string(),
                )
            };
            renderer.check_rgba8_readback(size).map_err(read_failed)?;
            let texture = rendered(exporter.render_next_texture(snapshot, &**renderer, &frames))?;
            renderer.read_rgba8(&texture).map_err(read_failed)
        }
        Drawing::Cpu(renderer, _) => {
            texts
                .prepare_at_until(&**renderer, snapshot, time, size, cancel)
                .map_err(drawing_failed)?;
            let frames = FramesWithText::new(cache.provider(), texts).with_stop(cancel);
            Ok(
                rendered(exporter.render_next_texture(snapshot, &**renderer, &frames))?
                    .read_rgba8(),
            )
        }
    }
}

fn drawing_failed(error: alpha2_engine::EngineError) -> Alpha2Error {
    match error.code() {
        ErrorCode::Cancelled => Alpha2Error::Aborted,
        code => failed(code.as_str(), error.to_string()),
    }
}

fn rendered<I>(
    step: Result<ExportTextureStep<I>, alpha2_engine::EngineError>,
) -> Result<I, Alpha2Error> {
    match step.map_err(drawing_failed)? {
        ExportTextureStep::Rendered { texture, .. } => Ok(texture),
        ExportTextureStep::Waiting {
            missing_sources, ..
        } => Err(failed(
            "MISSING_INPUT",
            format!("the still is missing sources: {missing_sources:?}"),
        )),
        ExportTextureStep::Complete => Err(failed("INTERNAL", "a still rendered no frame")),
    }
}
