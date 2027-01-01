//! Rendering a project into a file with a platform's decoders and encoders: the container layer
//! reads sources and writes the output, and the platform's codecs do the rest.

use std::collections::{BTreeMap, HashMap};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use alpha2_container::{MatroskaFlavor, MatroskaWriter, Mp4Flavor, Mp4Writer};
use alpha2_engine::{
    EngineError, EngineProject, ErrorCode, Exporter, QualityProfile, TextTextures,
};
use alpha2_host_media::DecodePolicy;
use alpha2_host_media::audio_stream::{AudioBackends, AudioStream};
use alpha2_host_media::encode::{
    AudioEncodeConfig, AudioEncoders, EncodeSink, VideoEncodeConfig, VideoEncoders,
};
use alpha2_host_media::partial::{OutputTarget, PartialOutput, SeekNeed};
use alpha2_host_media::recovery::DecodeReport;
use alpha2_host_media::stills::{decode_still, read_still};
use alpha2_host_media::video_stream::{
    BackendKind, DecodePreference, DecoderReport, StreamOptions, VideoBackends, VideoStream,
};
use alpha2_host_pipeline::ProjectAudioRequest;
use alpha2_host_pipeline::audio_windows::{AudioWindowError, OpenAudio, WindowedAudioSources};
use alpha2_host_pipeline::export::{
    ExportError, ExportHost, ExportRenderer, SourceError, SourceStream, StreamSources, export_video,
};
use alpha2_host_pipeline::providers::ProviderFiles;
use alpha2_host_pipeline::text_file::{decode_user_text, not_text};
use alpha2_media::{
    CancelToken, Container, DecodeError, EncodeError, EncoderRefusal, OpenFailureKind, SourceId,
    SpeakerLayout,
};
use alpha2_model::{MediaKind, MediaSource, Project, ValidProject};
use alpha2_render::{CpuRenderer, Renderer};
use serde_json::json;

use crate::error::{Alpha2Error, EncoderRefusalRecord};
use crate::export_audio;
use crate::export_lanes::{Lanes, MixedSound, SoundCount};
use crate::export_options;
use crate::inputs::Reads;
use crate::notes::DrawNotes;
use crate::platform::ExportJob;
use crate::session::{ExportOutcome, ExportProgressEvent, RendererMode, VideoFrameMode};
use crate::zero_copy::{DeviceRequest, GpuFrames};

/// A platform's codec factories.
pub(crate) struct MediaBackends {
    pub video_decoders: Arc<dyn VideoBackends>,
    pub audio_decoders: Arc<dyn AudioBackends>,
    pub video_encoders: Arc<dyn VideoEncoders>,
    pub audio_encoders: Arc<dyn AudioEncoders>,
}

/// Video streams a source reader may keep open beyond the most its timeline reads at once.
pub(crate) const SPARE_SESSIONS: usize = 2;

/// Samples per block of the offline mix.
pub(crate) const AUDIO_BLOCK: usize = 4096;

/// Bytes the open extension sources may hold, as the desktop host's default.
const PROVIDER_SOURCE_BYTES: u64 = 512 << 20;

/// Exports `job`, again on the software video encoder when the hardware video encoder failed.
pub(crate) fn export(job: &ExportJob, media: &MediaBackends) -> Result<ExportOutcome, Alpha2Error> {
    match attempt(job, media, None) {
        Err(Failure::HardwareEncoder { encoder, error }) if !job.cancel.is_cancelled() => {
            alpha2_os::diagnostic!(
                "alpha2 mobile export: the hardware video encoder failed ({error}); exporting again in software"
            );
            let broken = EncoderRefusal {
                encoder,
                hardware_accelerated: true,
                kind: OpenFailureKind::Unknown,
                reason: error.to_string(),
            };
            attempt(job, media, Some(broken.clone())).map_err(|failure| {
                let mut error = failure.into_error();
                if let Alpha2Error::EncodersRefused { reason, refusals } = &mut error {
                    *reason = format!("{}; {reason}", broken.reason);
                    refusals.insert(0, EncoderRefusalRecord::from(&broken));
                }
                error
            })
        }
        outcome => outcome.map_err(Failure::into_error),
    }
}

/// Why an attempt stopped.
pub(crate) enum Failure {
    /// The hardware video encoder failed; the software one may succeed.
    HardwareEncoder { encoder: String, error: EncodeError },
    /// Anything else.
    Other(Alpha2Error),
}

impl Failure {
    fn into_error(self) -> Alpha2Error {
        match self {
            Self::HardwareEncoder { error, .. } => error.into(),
            Self::Other(error) => error,
        }
    }

    pub(crate) const fn is_cancel(&self) -> bool {
        matches!(
            self,
            Self::Other(Alpha2Error::Aborted)
                | Self::HardwareEncoder {
                    error: EncodeError::Cancelled,
                    ..
                }
        )
    }
}

impl From<Alpha2Error> for Failure {
    fn from(error: Alpha2Error) -> Self {
        Self::Other(error)
    }
}

pub(crate) fn failed(code: &str, reason: impl Into<String>) -> Alpha2Error {
    Alpha2Error::Failed {
        details: None,
        code: code.into(),
        reason: reason.into(),
    }
}

/// The writer of `container` into `file`.
fn writer(
    container: Container,
    file: std::fs::File,
) -> Result<Box<dyn alpha2_container::ContainerWriter>, Alpha2Error> {
    Ok(match container {
        Container::Mp4 => Box::new(Mp4Writer::create(file, Mp4Flavor::Mp4)),
        Container::Mov => Box::new(Mp4Writer::create(file, Mp4Flavor::Mov)),
        Container::Mkv => Box::new(MatroskaWriter::create(file, MatroskaFlavor::Matroska)),
        Container::Webm => Box::new(MatroskaWriter::create(file, MatroskaFlavor::WebM)),
        Container::Wav => {
            return Err(Alpha2Error::invalid(
                alpha2_media::ContainerError::VideoNotOffered { container }.to_string(),
            ));
        }
    })
}

pub(crate) fn read_resources<'a>(
    resources: impl IntoIterator<Item = &'a alpha2_model::EffectResource> + 'a,
    effect_assets: &'a HashMap<String, PathBuf>,
) -> impl Iterator<Item = Result<(&'a str, alpha2_render::Lut3dData), String>> + 'a {
    resources.into_iter().map(|resource| {
        let id = resource.id.as_str();
        let path = effect_assets
            .get(id)
            .ok_or_else(|| format!("effect resource {id} has no asset path"))?;
        let bytes = alpha2_os::read_regular(path, alpha2_extensions::MAX_RESOURCE_BYTES, || {
            ControlFlow::Continue(())
        })
        .map_err(|error| format!("effect resource {id}: {error}"))?;
        let text = decode_user_text(&bytes)
            .map_err(|offset| not_text(&format!("effect resource {id}"), path, offset))?;
        let data = alpha2_render::Lut3dData::from_cube(&text)
            .map_err(|error| format!("effect resource {id}: {error}"))?;
        Ok((id, data))
    })
}

/// Registers the project's effect resources (3D LUTs) from their asset files with `drawing`.
pub(crate) fn register_resources(
    project: &Project,
    effect_assets: &HashMap<String, PathBuf>,
    drawing: &mut Drawing,
) -> Result<(), Alpha2Error> {
    for resource in read_resources(&project.effect_resources, effect_assets) {
        let (id, data) = resource.map_err(Alpha2Error::invalid)?;
        drawing.register_lut3d(id, &data).map_err(|error| {
            failed(
                ErrorCode::of(&error).map_or("ALPHA2_ERROR", ErrorCode::as_str),
                error.to_string(),
            )
        })?;
    }
    Ok(())
}

/// Text rendering with the session's fonts, each under every family name it has.
pub(crate) fn text_textures(
    fonts: &[crate::session::LoadedFont],
) -> Result<TextTextures, Alpha2Error> {
    let mut texts = TextTextures::new();
    for font in fonts {
        for family in &font.families {
            texts
                .add_checked_font(font.face.with_family(family.clone()))
                .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
        }
    }
    Ok(texts)
}

const MAX_PLUGIN_DRAW_THREADS: usize = 4;

pub(crate) fn plugin_draw_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |threads| threads.get().min(MAX_PLUGIN_DRAW_THREADS))
}

/// The renderer an export draws with; the GPU renderer's frames stay on its device when it
/// imports decoder surfaces. The CPU renderer keeps why no GPU was used when one was allowed.
pub(crate) enum Drawing {
    Gpu(Box<Renderer>, Option<GpuFrames>),
    Cpu(Box<CpuRenderer>, Option<String>),
}

impl Drawing {
    pub(crate) fn open(
        mode: RendererMode,
        frames: VideoFrameMode,
        log: Option<&Arc<alpha2_gpu::GpuDiagnosticLog>>,
    ) -> Result<Self, Alpha2Error> {
        let cpu = |unavailable| {
            let threads = std::thread::available_parallelism().map_or(2, usize::from);
            Self::Cpu(Box::new(CpuRenderer::new(threads)), unavailable)
        };
        if mode == RendererMode::Cpu {
            return Ok(cpu(None));
        }
        let import = frames == VideoFrameMode::Auto;
        match crate::zero_copy::open(&DeviceRequest::Product, import) {
            Ok((gpu, frames)) => {
                let log = log.cloned();
                gpu.set_diagnostic_handler(move |diagnostic| {
                    alpha2_os::diagnostic!("alpha2 export: GPU: {diagnostic}");
                    if let Some(log) = &log {
                        log.push(diagnostic);
                    }
                });
                let mut renderer = Renderer::new(gpu);
                // The CPU renderer has the built-in effects; the GPU one compiles them here.
                renderer.register_builtins().map_err(|diagnostics| {
                    failed(
                        "INTERNAL",
                        format!("built-in effects failed to compile: {diagnostics}"),
                    )
                })?;
                Ok(Self::Gpu(Box::new(renderer), frames))
            }
            Err(error) if mode == RendererMode::Gpu => Err(Alpha2Error::GpuInitFailed {
                reason: error.to_string(),
            }),
            Err(error) => {
                alpha2_os::diagnostic!("alpha2 export: no GPU, drawing on the CPU: {error}");
                Ok(cpu(Some(error.to_string())))
            }
        }
    }

    /// Why no GPU draws, when one was allowed and none could be used.
    pub(crate) fn gpu_unavailable(&self) -> Option<&str> {
        match self {
            Self::Cpu(_, unavailable) => unavailable.as_deref(),
            Self::Gpu(..) => None,
        }
    }

    pub(crate) fn as_export(&self) -> ExportRenderer<'_> {
        match self {
            Self::Gpu(renderer, _) => ExportRenderer::Gpu(renderer),
            Self::Cpu(renderer, _) => ExportRenderer::Cpu(renderer),
        }
    }

    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::Gpu(..) => "gpu",
            Self::Cpu(..) => "cpu",
        }
    }

    pub(crate) fn intermediate_format(&self) -> wgpu::TextureFormat {
        match self {
            Self::Gpu(renderer, _) => renderer.intermediate_format(),
            Self::Cpu(..) => wgpu::TextureFormat::Rgba16Float,
        }
    }

    pub(crate) fn effect_registry(&self) -> Option<&dyn crate::effects::EffectRegistry> {
        match self {
            Self::Gpu(renderer, _) => Some(&**renderer),
            Self::Cpu(..) => None,
        }
    }

    pub(crate) const fn gpu_frames(&self) -> Option<&GpuFrames> {
        match self {
            Self::Gpu(_, frames) => frames.as_ref(),
            Self::Cpu(..) => None,
        }
    }

    pub(crate) fn register_lut3d(
        &mut self,
        id: &str,
        data: &alpha2_render::Lut3dData,
    ) -> Result<(), alpha2_render::RenderError> {
        match self {
            Self::Gpu(renderer, _) => renderer.register_lut3d(id, data),
            Self::Cpu(renderer, _) => renderer.register_lut3d(id, data),
        }
    }

    pub(crate) fn unregister_resource(&self, id: &str) {
        match self {
            Self::Gpu(renderer, _) => renderer.unregister_effect_resource(id),
            Self::Cpu(renderer, _) => renderer.unregister_effect_resource(id),
        };
    }

    pub(crate) fn gpu_lost(&self) -> bool {
        match self {
            Self::Gpu(renderer, _) => renderer.poll_gpu_lost().is_some(),
            Self::Cpu(..) => false,
        }
    }
}

#[allow(clippy::too_many_lines)]
fn attempt(
    job: &ExportJob,
    media: &MediaBackends,
    broken: Option<EncoderRefusal>,
) -> Result<ExportOutcome, Failure> {
    let request = &job.request;
    export_audio::check(request)?;
    let effects = crate::effects::EffectSet::parse(request.effects_json.as_deref())?;
    let project = ValidProject::from_json(&request.project_json)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    let mut snapshot = EngineProject::of_valid(project.clone())
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    let output = PathBuf::from(&request.output_path);
    let format = alpha2_media::resolve_export_format(&alpha2_media::ExportFormatRequest {
        container: request
            .container
            .as_deref()
            .map(parse_container)
            .transpose()?,
        output_extension: output.extension().and_then(std::ffi::OsStr::to_str),
        video: request
            .video_codec
            .as_deref()
            .map(parse_video)
            .transpose()?,
        audio: request
            .audio_codec
            .as_deref()
            .map(export_audio::parse_audio)
            .transpose()?,
        include_video: request.include_video.unwrap_or(true),
        ..alpha2_media::ExportFormatRequest::default()
    })
    .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    let container = format.container;
    if format.video.is_none() {
        let range = export_range(&snapshot, request.start_ticks, request.end_ticks)?;
        return export_audio::export_without_video(
            job,
            media,
            (&project, &snapshot, range),
            (container, format.audio),
        )
        .map_err(Failure::Other);
    }
    let stems = export_audio::stems(request, &project)?;
    let (Some(video_codec), Some(audio_codec)) = (format.video, format.audio.encoded()) else {
        return Err(Alpha2Error::invalid(
            alpha2_media::ContainerError::VideoNotOffered { container }.to_string(),
        )
        .into());
    };
    let pixels = export_options::pixels(video_codec, container, request.bit_depth)?;
    let settings = &project.settings;
    let rate = export_options::frame_rate(request.frame_rate, settings.frame_rate)?;
    export_options::check_audio_quality(request.audio_quality.as_ref())?;
    let loudness = export_options::loudness(
        request.loudness,
        request.include_audio,
        project.sources.iter().any(MediaSource::is_audible),
    )?;
    let range = export_range(&snapshot, request.start_ticks, request.end_ticks)?;
    let assets = request
        .assets
        .iter()
        .map(|(id, path)| (id.clone(), PathBuf::from(path)))
        .collect::<HashMap<_, _>>();
    snapshot.set_opaque_sources(crate::covers::OpaqueFiles::default().of(
        &snapshot,
        range,
        &assets,
        &job.cancel,
    ));
    let mut exporter = Exporter::new(
        &snapshot,
        range,
        rate,
        QualityProfile::export(),
        video_codec,
    )
    .map_err(|error| match &error {
        // A composition that cannot draw fails with the engine's code, as on the desktop.
        EngineError::Evaluate(_) => failed(error.code().as_str(), error.to_string()),
        _ => Alpha2Error::invalid(error.to_string()),
    })?
    .with_pixels(pixels);
    let size = exporter
        .render_size(&snapshot)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    let video_rate = export_options::video_rate(
        request.video_quality.as_ref(),
        video_codec,
        (size.width, size.height),
        rate,
    )?;
    let effect_assets = request
        .effect_assets
        .iter()
        .map(|(id, path)| (id.clone(), PathBuf::from(path)))
        .collect::<HashMap<_, _>>();

    let has_audio = request.include_audio && project.sources.iter().any(MediaSource::is_audible);
    let reads_sound = has_audio || !stems.is_empty();
    request.inputs().require(
        &project,
        Reads {
            pictures: true,
            sound: reads_sound,
        },
    )?;

    let window = exporter
        .audio_window(settings.sample_rate)
        .map_err(|error| failed(error.code().as_str(), error.to_string()))?;
    export_audio::check_stem_lengths(&stems, settings.sample_rate, window.frames)?;

    hold(job)?;
    let mut drawing = Drawing::open(job.config.renderer, job.config.video_frames, None)?;
    export_options::check_intermediate(pixels, drawing.intermediate_format())?;
    register_resources(&project, &effect_assets, &mut drawing)?;
    let mut runtime = crate::effects::RuntimeEffects::default();
    runtime.apply(drawing.effect_registry(), effects);
    runtime.check(&snapshot)?;
    let mut texts = text_textures(&job.fonts)?;

    let mut notes = DrawNotes::default();
    let audio_sources = reads_sound
        .then(|| {
            export_audio::MixSources::open(
                (&project, &assets),
                media,
                loudness,
                &job.budget,
                &notes.decode,
            )
        })
        .transpose()?;

    let target = OutputTarget {
        path: output.clone(),
        existing: if request.overwrite {
            alpha2_host_media::partial::ExistingOutput::Replace
        } else {
            alpha2_host_media::partial::ExistingOutput::Refuse
        },
    };
    let encode = |error: EncodeError| Failure::Other(error.into());
    let mut partial = PartialOutput::claim(&target, SeekNeed::Required).map_err(encode)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(partial.write_path())
        .map_err(|error| encode(EncodeError::Output(error.to_string())))?;

    let video_config = VideoEncodeConfig {
        codec: video_codec,
        width: size.width,
        height: size.height,
        frame_rate: rate,
        layout: exporter.pixels(),
        rate: video_rate.control,
        color: exporter.encoding().color,
        keyframe_interval: u32::try_from(alpha2_host_media::encode_policy::keyframe_interval(rate))
            .unwrap_or(1),
        software: broken.is_some(),
    };
    let video_encoder = media.video_encoders.open(&video_config).map_err(encode)?;
    let hardware = video_encoder.hardware();
    let video_encoder_name = video_encoder.name().to_owned();
    let encoder_fallbacks = broken
        .iter()
        .map(|broken| encoder_fallback(broken, "encode-failed"))
        .chain(
            video_encoder
                .refused()
                .iter()
                .map(|refused| encoder_fallback(refused, "open-failed")),
        )
        .collect::<Vec<_>>();
    let encode = |error: EncodeError| match error {
        EncodeError::EncoderRejected { .. } if hardware => Failure::HardwareEncoder {
            encoder: video_encoder_name.clone(),
            error,
        },
        error => Failure::Other(error.into()),
    };
    let audio_rate = has_audio
        .then(|| export_options::audio_rate(request.audio_quality.as_ref(), audio_codec))
        .transpose()?;
    let audio = match audio_rate {
        Some(audio_rate) => {
            let config = AudioEncodeConfig {
                codec: audio_codec,
                project_rate: settings.sample_rate,
                speakers: SpeakerLayout::STEREO,
                bitrate: audio_rate.bitrate,
            };
            Some((media.audio_encoders.open(&config).map_err(encode)?, config))
        }
        None => None,
    };
    let audio_encoder_name = audio.as_ref().map(|(encoder, _)| encoder.name().to_owned());
    let audio_bitrate = audio.as_ref().map(|(encoder, _)| encoder.bitrate());
    let lanes = Lanes::new(&job.cancel, &job.paused);
    let (mut sink, mut sound) = EncodeSink::new(
        writer(container, file)?,
        video_encoder,
        video_config,
        audio,
        lanes.pictures.clone(),
    );
    let mut stems = export_audio::OpenStems::open(
        stems,
        media,
        settings.sample_rate,
        target.existing,
        &job.cancel,
    )
    .map_err(encode)?;

    let count = SoundCount::new(
        audio_sources
            .as_ref()
            .map_or(0, |_| u64::try_from(window.frames).unwrap_or(0)),
        loudness.is_some(),
    );
    let mix = audio_sources.map(|sources| {
        let (lanes, count, snapshot) = (&lanes, &count, &snapshot);
        let (lane, stems) = (sound.as_mut(), &mut stems);
        || {
            let taps = stems.taps();
            export_audio::mix(
                snapshot,
                &ProjectAudioRequest {
                    channels: 2,
                    start_sample: window.start_sample,
                    total_frames: window.frames,
                    block_sizes: &[AUDIO_BLOCK],
                    taps: &taps,
                },
                sources,
                (
                    &mut MixedSound {
                        lane,
                        gate: &job.paused,
                        count,
                    },
                    &mut stems.sinks(),
                ),
                &lanes.sound,
                |done| {
                    job.paused.wait(&lanes.sound);
                    count.measured(done);
                    Ok(())
                },
            )
            .map_err(|error| Failure::Other(export_audio::mix_error(error)))
        }
    });

    let preference = crate::session::decode_preference(job.config.video_decode);
    let providers = notes.provider_media(
        &snapshot,
        provider_files(job),
        (size.width, size.height),
        PROVIDER_SOURCE_BYTES,
    );
    let gpu_frames = drawing.gpu_frames();
    let decoders = gpu_frames.map_or_else(
        || Arc::clone(&media.video_decoders),
        |frames| Arc::clone(&frames.decoders),
    );
    // The limit sits above the peak of cursors reading at once, so it only catches a leak.
    let alpha2_host_pipeline::cursor::VisualDecodeReads {
        decoder_peak: peak,
        kept_peak,
        reads,
        ..
    } = alpha2_host_pipeline::cursor::visual_decode_reads(&snapshot, range);
    providers.share_budget(kept_peak);
    let mut sources = StreamSources::new(source_opener(
        &project,
        assets.clone(),
        Some(decoders),
        preference,
    ))
    .with_providers(providers)
    .with_reads(reads)
    .with_session_limit(peak + SPARE_SESSIONS);
    if let Some(gpu_frames) = gpu_frames {
        sources = sources.with_surface_import(Arc::clone(&gpu_frames.import));
    }
    let mut targets = gpu_frames
        .and_then(GpuFrames::encoder_targets)
        .filter(|_| !withheld_targets());
    let mut pictures = Pictures {
        job,
        cancel: &lanes.pictures,
        count: &count,
        encoded: 0,
        total: exporter.progress().total,
        told: None,
    };
    let (drawn, loudness_outcome) = lanes.run(&count, mix, || {
        let drawn = export_video(
            &snapshot,
            &mut exporter,
            (drawing.as_export(), targets.as_deref_mut()),
            &mut texts,
            &mut sources,
            &mut sink,
            (&job.budget, &lanes.pictures),
            &mut pictures,
        )
        .map_err(|error| match error {
            ExportError::Encode(error) => encode(error),
            error => Failure::Other(export_error_to_alpha2(error)),
        })?;
        sink.end_pictures().map_err(encode)?;
        pictures.wait_for_sound(&mut sink).map_err(encode)?;
        Ok(drawn)
    })?;
    let loudness_outcome = loudness_outcome.flatten();
    #[cfg(test)]
    if let Drawing::Gpu(renderer, _) = &drawing {
        hooks::PASSES
            .lock()
            .expect("lock")
            .insert(output.clone(), renderer.diagnostics().graph_passes);
    }
    notes.drew(sources.dropped_layers(), &texts);
    let decoder_handovers = sources.handovers();
    let decoders = decoders_json(&sources.decoders());
    drop(sources);
    let surface_frames = drawing.gpu_frames().map_or(0, GpuFrames::imported);
    let surface_fallbacks = drawing.gpu_frames().map_or(0, GpuFrames::fallbacks);
    let in_place = drawing.gpu_frames().map_or(0, GpuFrames::rendered_in_place);
    let applied_rate_control = sink.video_encoder().2;
    let stems = stems.seal().map_err(encode)?;
    sink.finish().map_err(encode)?;
    let stems = stems
        .publish_with(&mut partial, &job.cancel)
        .map_err(encode)?;
    let mut report = json!({
        "container": container.as_str(),
        "videoCodec": video_codec.as_str(),
        "videoEncoder": video_encoder_name,
        "videoEncoderFallbacks": encoder_fallbacks,
        "hardwareEncoder": hardware,
        "softwareRetry": broken.is_some(),
        "audioCodec": audio_encoder_name.as_ref().map(|_| audio_codec.as_str()),
        "audioEncoder": audio_encoder_name,
        "audioBitrate": audio_bitrate,
        "videoRateControl": video_rate.to_json(applied_rate_control.as_str()),
        "audioRateControl": audio_rate.map(export_options::ResolvedAudioRate::to_json),
        "frameRate": {"num": rate.numerator(), "den": rate.denominator()},
        "renderer": drawing.name(),
        "gpuUnavailable": drawing.gpu_unavailable(),
        "surfaceFrames": surface_frames,
        "surfaceFallbacks": surface_fallbacks,
        "framesRenderedInPlace": in_place,
        "framesOverlapped": drawn.frames_overlapped,
        "decoderHandovers": decoder_handovers,
        "decoders": decoders,
        "frames": pictures.encoded,
        "width": size.width,
        "height": size.height,
        "bitDepth": pixels.bit_depth.bits(),
        "loudness": loudness_outcome.as_ref().map(alpha2_host_media::LoudnessOutcome::to_json),
        "stems": stems,
    });
    notes.write_into(&mut report);
    Ok(ExportOutcome {
        output_path: request.output_path.clone(),
        report_json: report.to_string(),
    })
}

#[cfg(test)]
fn withheld_targets() -> bool {
    hooks::WITHHOLD_TARGETS.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(not(test))]
const fn withheld_targets() -> bool {
    false
}

#[cfg(test)]
pub(crate) mod hooks {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    pub(crate) static WITHHOLD_TARGETS: AtomicBool = AtomicBool::new(false);
    pub(crate) static PASSES: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());
}

pub(crate) fn export_error_to_alpha2(error: ExportError) -> Alpha2Error {
    match error {
        ExportError::Cancelled => Alpha2Error::Aborted,
        ExportError::Encode(error) => error.into(),
        ExportError::Source { source, error } => source_error_to_alpha2(&source, *error),
        ExportError::Engine(error) => failed(error.code().as_str(), error.to_string()),
        ExportError::Render { code, message } => failed(code.as_str(), message),
        error @ ExportError::Stalled { .. } => failed("DECODE_STALLED", error.to_string()),
    }
}

fn source_error_to_alpha2(source: &SourceId, error: SourceError) -> Alpha2Error {
    let named = |reason: String| format!("source {source}: {reason}");
    match error {
        SourceError::Cancelled => Alpha2Error::Aborted,
        SourceError::Coded { code, message } => failed(code, named(message)),
        SourceError::Unusable(reason) => failed("ALPHA2_ERROR", named(reason)),
        SourceError::Decode(error) => match Alpha2Error::from(error) {
            Alpha2Error::InvalidInput { problems } => {
                Alpha2Error::invalid(named(problems.join("\n")))
            }
            Alpha2Error::Unsupported { reason } => Alpha2Error::Unsupported {
                reason: named(reason),
            },
            Alpha2Error::Failed {
                code,
                reason,
                details,
            } => Alpha2Error::Failed {
                code,
                reason: named(reason),
                details,
            },
            error => error,
        },
    }
}

/// Waits while the session is paused; [`Alpha2Error::Aborted`] once the export is cancelled.
fn hold(job: &ExportJob) -> Result<(), Alpha2Error> {
    job.paused.wait_while_paused(&job.cancel, &job.held);
    if job.cancel.is_cancelled() {
        return Err(Alpha2Error::Aborted);
    }
    Ok(())
}

struct Pictures<'a> {
    job: &'a ExportJob,
    cancel: &'a CancelToken,
    count: &'a SoundCount,
    encoded: u64,
    total: u64,
    told: Option<ExportProgressEvent>,
}

impl Pictures<'_> {
    fn tell(&mut self) {
        let event = ExportProgressEvent {
            frames_done: self.encoded,
            frames_total: self.total,
            sound_done: self.count.done(),
            sound_total: self.count.total(),
        };
        if self.told.as_ref() != Some(&event) {
            self.job.progress.report(event.clone(), &self.job.cancel);
            self.told = Some(event);
        }
    }

    fn wait_for_sound(&mut self, sink: &mut EncodeSink) -> Result<(), EncodeError> {
        const LOOK: std::time::Duration = std::time::Duration::from_millis(100);

        loop {
            self.wait_while_held();
            if self.cancel.is_cancelled() {
                return Err(EncodeError::Cancelled);
            }
            let ended = if sink.has_all_sound() {
                self.count.wait_for_end(LOOK)
            } else {
                sink.wait_for_sound(LOOK)?;
                false
            };
            self.tell();
            if ended {
                return Ok(());
            }
        }
    }
}

impl ExportHost for Pictures<'_> {
    fn held(&self) -> bool {
        self.job.paused.is_paused()
    }

    fn wait_while_held(&mut self) {
        self.job
            .paused
            .wait_while_paused(self.cancel, &self.job.held);
    }

    fn report(&mut self, done: u64, _total: u64) {
        self.encoded = done;
        self.tell();
    }

    fn waiting(&mut self) {
        self.tell();
    }
}

fn decoders_json(decoders: &BTreeMap<SourceId, Vec<DecoderReport>>) -> serde_json::Value {
    decoders
        .iter()
        .flat_map(|(source, reports)| reports.iter().map(move |report| (source, report)))
        .map(|(source, report)| {
            let fallbacks = report
                .fallbacks
                .iter()
                .map(|fallback| {
                    json!({
                        "component": fallback.component,
                        "kind": fallback.kind.name(),
                        "reason": fallback.reason,
                    })
                })
                .collect::<Vec<_>>();
            json!({
                "source": source.as_str(),
                "component": report.component,
                "hardware": report.kind == BackendKind::Hardware,
                "fallbacks": fallbacks,
            })
        })
        .collect()
}

fn encoder_fallback(refusal: &EncoderRefusal, reason: &str) -> serde_json::Value {
    json!({
        "encoder": refusal.encoder,
        "hardwareAccelerated": refusal.hardware_accelerated,
        "kind": refusal.kind.as_str(),
        "reason": reason,
        "detail": refusal.reason,
    })
}

/// The files the request names for the extension sources.
fn provider_files(job: &ExportJob) -> ProviderFiles {
    let request = &job.request;
    files_of(
        &request.assets,
        &request.frames,
        &request.resources,
        &job.fonts,
    )
}

/// The provider files of a request's assets, sequence frames and resources, with the session's
/// fonts.
pub(crate) fn files_of(
    assets: &HashMap<String, String>,
    frames: &HashMap<String, Vec<String>>,
    resources: &HashMap<String, HashMap<String, String>>,
    fonts: &[crate::session::LoadedFont],
) -> ProviderFiles {
    ProviderFiles {
        originals: assets
            .iter()
            .map(|(id, path)| (id.clone(), PathBuf::from(path).into()))
            .collect(),
        frames: frames
            .iter()
            .map(|(id, paths)| {
                let paths = paths
                    .iter()
                    .map(|path| (!path.is_empty()).then(|| PathBuf::from(path)))
                    .collect();
                (id.clone(), paths)
            })
            .collect(),
        fonts: fonts
            .iter()
            .map(|font| Arc::clone(&font.face.font().bytes))
            .collect(),
        resources: resources
            .iter()
            .map(|(id, files)| {
                let files = files
                    .iter()
                    .map(|(locator, path)| (locator.clone(), PathBuf::from(path).into()))
                    .collect();
                (id.clone(), files)
            })
            .collect(),
    }
}

fn parse_container(name: &str) -> Result<Container, Alpha2Error> {
    Container::ALL
        .into_iter()
        .find(|container| container.as_str() == name)
        .ok_or_else(|| Alpha2Error::invalid(format!("container: unknown container {name}")))
}

fn parse_video(name: &str) -> Result<alpha2_media::VideoCodec, Alpha2Error> {
    serde_json::from_value(json!(name))
        .map_err(|_| Alpha2Error::invalid(format!("videoCodec: unknown codec {name}")))
}

/// The request's ticks to export, each unset end taken from the project's default export range.
fn export_range(
    snapshot: &EngineProject,
    start: Option<i64>,
    end: Option<i64>,
) -> Result<alpha2_time::TimeRange, Alpha2Error> {
    let (start, end) = if let (Some(start), Some(end)) = (start, end) {
        (start, end)
    } else {
        let whole = snapshot
            .project()
            .default_export_range()
            .ok_or_else(|| Alpha2Error::invalid("the timeline is empty"))?;
        (
            start.unwrap_or(whole.start().ticks()),
            end.unwrap_or(whole.end().ticks()),
        )
    };
    if start < 0 {
        return Err(Alpha2Error::invalid("startTicks must be 0 or more"));
    }
    let [start, end] = [start, end].map(alpha2_time::MediaTime::from_ticks);
    alpha2_time::TimeRange::new(start, end)
        .map_err(|error| Alpha2Error::invalid(format!("export range: {error}")))
}

/// The still picture at `path`, if the file is one.
///
/// # Errors
/// The file does not read, or a still does not decode.
pub(crate) fn open_still(path: &Path) -> Result<Option<SourceStream>, SourceError> {
    let Some(bytes) = read_still(path)
        .map_err(|error| SourceError::Unusable(format!("{}: {error}", path.display())))?
    else {
        return Ok(None);
    };
    let still = decode_still(&bytes)?;
    Ok(Some(SourceStream::Still(Arc::new(
        still.into_video_frame(),
    ))))
}

#[cfg(test)]
pub(crate) static VIDEOS_OPENED: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// A source file as frames: a still picture, or the default video track of a container.
pub(crate) fn open_source(
    path: &Path,
    decoders: Arc<dyn VideoBackends>,
    options: StreamOptions,
) -> Result<SourceStream, SourceError> {
    if let Some(still) = open_still(path)? {
        return Ok(still);
    }
    #[cfg(test)]
    VIDEOS_OPENED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stream = VideoStream::open_file(path, decoders, options)?;
    Ok(SourceStream::Video(Box::new(stream)))
}

/// Opens the project's sources as frames, for an export, a preview or stills alike: audio-only
/// sources have no pictures, files open as stills or through `video`'s decoders, and without
/// decoders only stills open.
pub(crate) fn source_opener(
    project: &Project,
    assets: HashMap<String, PathBuf>,
    video: Option<Arc<dyn VideoBackends>>,
    preference: DecodePreference,
) -> impl Fn(&SourceId) -> Result<SourceStream, SourceError> + Send + Sync + 'static {
    let declared = project
        .sources
        .iter()
        .map(|source| {
            (
                source.id.clone(),
                (source.kind, source.declared_video_color()),
            )
        })
        .collect::<HashMap<_, _>>();
    move |id: &SourceId| {
        let (kind, color) = declared
            .get(id)
            .copied()
            .unwrap_or((MediaKind::Video, None));
        if kind == MediaKind::Audio {
            return Ok(SourceStream::AudioOnly);
        }
        let path = assets.get(id.as_str()).ok_or_else(|| SourceError::Coded {
            code: "MISSING_INPUT",
            message: "the source has no asset path".into(),
        })?;
        match &video {
            Some(video) => open_source(
                path,
                Arc::clone(video),
                StreamOptions {
                    preference,
                    declared_color: color,
                    ..StreamOptions::default()
                },
            ),
            None => open_still(path)?.ok_or_else(|| {
                SourceError::Decode(DecodeError::Unsupported(
                    "this platform has no video decoders".into(),
                ))
            }),
        }
    }
}

pub(crate) fn probe_source(path: &Path, media: &MediaBackends) -> Result<Option<String>, String> {
    let video = open_source(
        path,
        Arc::clone(&media.video_decoders),
        StreamOptions::default(),
    );
    match &video {
        Ok(SourceStream::Video(stream)) => {
            return Ok(stream.dropped_layer().map(|dropped| dropped.reason.clone()));
        }
        Ok(_) => return Ok(None),
        Err(_) => {}
    }
    AudioStream::open_file(
        path,
        Arc::clone(&media.audio_decoders),
        48_000,
        None,
        DecodePolicy::default(),
    )
    .map(|_| None)
    .map_err(|audio| {
        format!(
            "no video ({}) and no audio ({audio})",
            video
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default()
        )
    })
}

pub(crate) const AUDIO_WINDOW_BYTES: u64 = 256 << 20;

/// Windows over the audio of every audible source the timeline uses, decoded at the project rate
/// as the mix reaches it, within a quarter of the memory free now and at most `ceiling` bytes.
///
/// # Errors
/// `MISSING_INPUT` for a used audible source without an asset.
pub(crate) fn audio_windows(
    project: &Project,
    assets: &HashMap<String, PathBuf>,
    decoders: Arc<dyn AudioBackends>,
    (project_rate, ceiling): (u32, u64),
    report: Option<Arc<DecodeReport>>,
) -> Result<WindowedAudioSources<AudioStream>, Alpha2Error> {
    let open = audio_opener(project, assets, decoders, project_rate, report)?;
    let bytes = alpha2_os::memory_capacity()
        .headroom()
        .map_or(ceiling, |free| (free / 4).min(ceiling));
    Ok(WindowedAudioSources::new(project_rate, bytes, open))
}

pub(crate) fn audio_opener(
    project: &Project,
    assets: &HashMap<String, PathBuf>,
    decoders: Arc<dyn AudioBackends>,
    project_rate: u32,
    report: Option<Arc<DecodeReport>>,
) -> Result<OpenAudio<AudioStream>, Alpha2Error> {
    let mut paths = HashMap::new();
    for source in project
        .used_sources()
        .into_iter()
        .filter(|source| source.is_audible())
    {
        let path = assets.get(source.id.as_str()).ok_or_else(|| {
            failed(
                "MISSING_INPUT",
                format!("audio source {} has no asset path", source.id),
            )
        })?;
        paths.insert(source.id.clone(), path.clone());
    }
    Ok(Arc::new(move |source, stream| {
        let path = paths.get(source).ok_or_else(|| {
            AudioWindowError::MissingInput(format!("audio source {source} has no asset path"))
        })?;
        let mut audio = AudioStream::open_file(
            path,
            Arc::clone(&decoders),
            project_rate,
            stream,
            DecodePolicy::default(),
        )
        .map_err(AudioWindowError::Decode)?;
        if let Some(report) = &report {
            let (report, source) = (Arc::clone(report), source.clone());
            audio.set_decode_reporter(move |diagnostic| report.record(&source, &diagnostic));
        }
        Ok(audio)
    }))
}

#[cfg(test)]
mod tests {
    mod cut_off;
    mod named_codecs;
    mod published_together;

    use alpha2_host_media::encode::{AudioEncodeBackend, EncodePoll, VideoEncodeBackend};

    use super::*;

    /// Reads nothing itself; PCM goes through `WithPcm`.
    struct NoDecoders;

    impl AudioBackends for NoDecoders {
        fn open(
            &self,
            _track: &alpha2_container::TrackInfo,
        ) -> Result<
            Box<dyn alpha2_host_media::audio_stream::AudioDecodeBackend>,
            alpha2_host_media::video_stream::BackendError,
        > {
            Err(alpha2_host_media::video_stream::BackendError::Unsupported(
                "PCM only".into(),
            ))
        }
    }

    /// 10 s of 16-bit mono silence at 8 kHz, which decodes to 1.92 MB of samples at 48 kHz.
    fn silence(path: &Path) {
        let bytes: u32 = 8_000 * 10 * 2;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + bytes).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend([1, 0, 1, 0]);
        wav.extend(8_000_u32.to_le_bytes());
        wav.extend(16_000_u32.to_le_bytes());
        wav.extend([2, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(bytes.to_le_bytes());
        wav.resize(wav.len() + bytes as usize, 0);
        std::fs::write(path, wav).expect("wav");
    }

    #[test]
    fn the_effect_resources_of_a_project_are_read_from_its_assets() {
        let tests = std::env::var_os("ALPHA2_TESTS_DIR").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests"),
            PathBuf::from,
        );
        let resource = |id: &str| serde_json::json!({ "id": id, "kind": "lut3d", "locator": format!("asset://{id}") });
        let project = Project::from_json(
            &serde_json::json!({
                "schema_version": 1,
                "id": "luts",
                "name": "LUTs",
                "settings": {
                    "width": 16,
                    "height": 16,
                    "frame_rate": { "num": 30, "den": 1 },
                    "sample_rate": 48000,
                },
                "sources": [],
                "effect_resources": [
                    resource("grade"),
                    resource("unlisted"),
                    resource("absent"),
                    resource("garbled"),
                    resource("utf16"),
                ],
                "timeline": { "tracks": [] },
            })
            .to_string(),
        )
        .expect("loads");
        let utf16 =
            std::env::temp_dir().join(format!("alpha2-mobile-utf16-{}.cube", std::process::id()));
        let cube = std::fs::read_to_string(tests.join("corpus/parity-grade.cube")).expect("cube");
        let marked = std::iter::once('\u{feff}')
            .chain(cube.chars())
            .collect::<String>();
        let encoded = marked
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        std::fs::write(&utf16, encoded).expect("write");
        let garbled =
            std::env::temp_dir().join(format!("alpha2-mobile-garbled-{}.cube", std::process::id()));
        std::fs::write(&garbled, "LUT_3D_SIZE 2\n0 0 0\n").expect("write");
        let assets = HashMap::from([
            ("grade".to_owned(), tests.join("corpus/parity-grade.cube")),
            ("absent".to_owned(), tests.join("corpus/no-such-grade.cube")),
            ("garbled".to_owned(), garbled.clone()),
            ("utf16".to_owned(), utf16.clone()),
        ]);
        let read = read_resources(&project.effect_resources, &assets)
            .map(|resource| resource.map(|(id, data)| (id.to_owned(), data.edge_length)))
            .collect::<Vec<_>>();
        let _ = std::fs::remove_file(garbled);
        let _ = std::fs::remove_file(utf16);
        assert_eq!(read.len(), 5);
        assert_eq!(read[4], Ok(("utf16".to_owned(), 5)));
        assert_eq!(read[0], Ok(("grade".to_owned(), 5)));
        for (result, id) in read[1..].iter().zip(["unlisted", "absent", "garbled"]) {
            let reason = result.as_ref().expect_err(id);
            assert!(
                reason.starts_with(&format!("effect resource {id}")),
                "{reason}"
            );
        }
    }

    #[test]
    fn a_still_past_the_still_cap_is_refused_before_it_is_read() {
        let dir = std::env::temp_dir().join(format!("alpha2-open-still-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("over.png");
        std::fs::copy(alpha2_test_support::corpus("parity-image.png"), &path).expect("copy");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open")
            .set_len(alpha2_host_media::stills::MAX_STILL_FILE_BYTES + 1)
            .expect("sparse length");
        let opened = open_still(&path).map(|still| still.is_some());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            matches!(&opened, Err(error) if error.to_string().contains("larger than")),
            "{opened:?}"
        );
    }

    #[test]
    fn an_export_without_a_range_starts_at_zero() {
        let tests = std::env::var_os("ALPHA2_TESTS_DIR").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests"),
            PathBuf::from,
        );
        let mut project = Project::from_json(
            &std::fs::read_to_string(tests.join("cases/host-video-export-project.json"))
                .expect("project"),
        )
        .expect("loads");
        let two_seconds = 2 * alpha2_time::TICKS_PER_SECOND;
        let clip = &mut project.timeline.tracks[0].clips[0];
        clip.timeline_range = alpha2_time::TimeRange::new(
            alpha2_time::MediaTime::from_ticks(two_seconds),
            alpha2_time::MediaTime::from_ticks(two_seconds + 120_000),
        )
        .expect("range");
        let snapshot = EngineProject::new(project).expect("snapshot");
        let range = |start, end| {
            export_range(&snapshot, start, end)
                .map(|range| (range.start().ticks(), range.end().ticks()))
                .ok()
        };
        assert_eq!(range(None, None), Some((0, two_seconds + 120_000)));
        assert_eq!(
            range(Some(two_seconds), None),
            Some((two_seconds, two_seconds + 120_000))
        );
        assert_eq!(range(None, Some(60_000)), Some((0, 60_000)));
    }

    /// Video encoders whose hardware sessions fail at a frame, and an audio encoder that fails
    /// when asked to; both record what they opened.
    #[derive(Default, PartialEq)]
    enum Software {
        #[default]
        Opens,
        IsMissing,
        IsCancelled,
    }

    #[derive(Default)]
    struct Encoders {
        /// Hardware video sessions fail to submit this frame.
        hardware_fails_at: Option<u64>,
        software: Software,
        cancel: CancelToken,
        /// The audio encoder fails every frame.
        audio_fails: bool,
        audio_finish_fails: bool,
        refused: Vec<EncoderRefusal>,
        /// Whether each video encoder opened was asked for software.
        video_opened: std::sync::Mutex<Vec<bool>>,
        audio_opened: std::sync::atomic::AtomicUsize,
        video_configs: std::sync::Mutex<Vec<VideoEncodeConfig>>,
        audio_configs: std::sync::Mutex<Vec<AudioEncodeConfig>>,
    }

    struct FakeVideo {
        hardware: bool,
        refused: Vec<EncoderRefusal>,
        fails_at: Option<u64>,
        submitted: u64,
        queued: std::collections::VecDeque<i64>,
        ended: bool,
        given: bool,
    }

    impl VideoEncodeBackend for FakeVideo {
        fn name(&self) -> &'static str {
            "fake"
        }

        fn hardware(&self) -> bool {
            self.hardware
        }

        fn refused(&self) -> &[EncoderRefusal] {
            &self.refused
        }

        fn timescale(&self) -> u32 {
            90_000
        }

        fn submit(
            &mut self,
            pts: i64,
            _planes: &[alpha2_host_media::encode::PlaneBuffer],
            _keyframe: bool,
        ) -> Result<alpha2_host_media::video_stream::Submit, EncodeError> {
            if self.hardware && self.fails_at == Some(self.submitted) {
                return Err(EncodeError::Adapter("the hardware session broke".into()));
            }
            self.submitted += 1;
            self.queued.push_back(pts);
            Ok(alpha2_host_media::video_stream::Submit::Accepted)
        }

        fn receive(&mut self, _wait: bool) -> Result<EncodePoll, EncodeError> {
            Ok(match self.queued.pop_front() {
                Some(pts) => {
                    self.given = true;
                    EncodePoll::Packet(alpha2_host_media::encode::EncodedPacket {
                        pts,
                        dts: pts,
                        keyframe: true,
                        data: bytes::Bytes::from_static(&[1]),
                    })
                }
                None if self.ended => EncodePoll::Drained,
                None => EncodePoll::Pending,
            })
        }

        fn finish_input(&mut self) -> Result<(), EncodeError> {
            self.ended = true;
            Ok(())
        }

        fn codec_private(&self) -> Option<bytes::Bytes> {
            self.given.then(|| bytes::Bytes::from_static(&[1, 0, 0, 0]))
        }

        fn applied_rate_control(&self) -> alpha2_host_media::rate_control::AppliedRateControl {
            alpha2_host_media::rate_control::AppliedRateControl::Bitrate
        }
    }

    struct FakeAudio {
        fails: bool,
        finish_fails: bool,
        queued: std::collections::VecDeque<i64>,
        ended: bool,
    }

    impl AudioEncodeBackend for FakeAudio {
        fn name(&self) -> &'static str {
            "fake audio"
        }

        fn sample_rate(&self) -> u32 {
            48_000
        }

        fn frame_size(&self) -> usize {
            1_024
        }

        fn bitrate(&self) -> u32 {
            128_000
        }

        fn submit(
            &mut self,
            pts: i64,
            _planes: &[Vec<f32>],
        ) -> Result<alpha2_host_media::video_stream::Submit, EncodeError> {
            if self.fails {
                return Err(EncodeError::Adapter("the audio session broke".into()));
            }
            self.queued.push_back(pts);
            Ok(alpha2_host_media::video_stream::Submit::Accepted)
        }

        fn receive(&mut self, _wait: bool) -> Result<EncodePoll, EncodeError> {
            Ok(match self.queued.pop_front() {
                Some(pts) => EncodePoll::Packet(alpha2_host_media::encode::EncodedPacket {
                    pts,
                    dts: pts,
                    keyframe: true,
                    data: bytes::Bytes::from_static(&[2]),
                }),
                None if self.ended => EncodePoll::Drained,
                None => EncodePoll::Pending,
            })
        }

        fn finish_input(&mut self) -> Result<(), EncodeError> {
            if self.finish_fails {
                return Err(EncodeError::Adapter(
                    "the audio session broke at the end".into(),
                ));
            }
            self.ended = true;
            Ok(())
        }

        fn codec_private(&self) -> Option<bytes::Bytes> {
            Some(bytes::Bytes::from_static(&[0x11, 0x90]))
        }

        fn priming(&self) -> u32 {
            0
        }
    }

    impl VideoEncoders for Encoders {
        fn open(
            &self,
            config: &VideoEncodeConfig,
        ) -> Result<Box<dyn VideoEncodeBackend>, EncodeError> {
            self.video_opened
                .lock()
                .expect("lock")
                .push(config.software);
            self.video_configs.lock().expect("lock").push(*config);
            if config.software && self.software == Software::IsCancelled {
                self.cancel.cancel();
            }
            if config.software && self.software == Software::IsMissing {
                let reason = "this system lists no software VP9 encoder";
                return Err(EncodeError::EncodersRefused {
                    message: reason.into(),
                    refusals: vec![EncoderRefusal {
                        encoder: "fake".into(),
                        hardware_accelerated: false,
                        kind: OpenFailureKind::Absent,
                        reason: reason.into(),
                    }],
                });
            }
            Ok(Box::new(FakeVideo {
                hardware: !config.software,
                refused: self.refused.clone(),
                fails_at: self.hardware_fails_at,
                submitted: 0,
                queued: std::collections::VecDeque::new(),
                ended: false,
                given: false,
            }))
        }
    }

    impl AudioEncoders for Encoders {
        fn open(
            &self,
            config: &AudioEncodeConfig,
        ) -> Result<Box<dyn AudioEncodeBackend>, EncodeError> {
            self.audio_opened
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.audio_configs.lock().expect("lock").push(*config);
            Ok(Box::new(FakeAudio {
                fails: self.audio_fails,
                finish_fails: self.audio_finish_fails,
                queued: std::collections::VecDeque::new(),
                ended: false,
            }))
        }
    }

    impl VideoBackends for NoDecoders {
        fn open(
            &self,
            _track: &alpha2_container::TrackInfo,
            _kind: alpha2_host_media::video_stream::BackendKind,
        ) -> Result<
            Box<dyn alpha2_host_media::video_stream::VideoDecodeBackend>,
            alpha2_host_media::video_stream::BackendError,
        > {
            Err(alpha2_host_media::video_stream::BackendError::Unsupported(
                "no decoders".into(),
            ))
        }
    }

    struct Quiet;

    impl crate::ExportProgress for Quiet {
        fn on_progress(
            &self,
            _event: crate::ExportProgressEvent,
        ) -> Result<(), crate::ProgressFailure> {
            Ok(())
        }
    }

    /// Exports a still and `audio` to `name`.mkv with `encoders` and the CPU renderer.
    fn export_with(
        encoders: &Arc<Encoders>,
        name: &str,
        audio: &Path,
    ) -> (PathBuf, Result<ExportOutcome, Alpha2Error>) {
        export_with_request(encoders, name, audio, crate::ExportRequest::default())
    }

    fn export_with_request(
        encoders: &Arc<Encoders>,
        name: &str,
        audio: &Path,
        request: crate::ExportRequest,
    ) -> (PathBuf, Result<ExportOutcome, Alpha2Error>) {
        let tests = std::env::var_os("ALPHA2_TESTS_DIR").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests"),
            PathBuf::from,
        );
        let output =
            std::env::temp_dir().join(format!("alpha2-mobile-{}-{name}.mkv", std::process::id()));
        let _ = std::fs::remove_file(&output);
        let path = |path: &Path| path.to_string_lossy().into_owned();
        let request = crate::ExportRequest {
            project_json: std::fs::read_to_string(
                tests.join("cases/host-audio-export-project.json"),
            )
            .expect("project"),
            assets: HashMap::from([
                (
                    "image-source".to_owned(),
                    path(&tests.join("corpus/cross_topology_parity.png")),
                ),
                ("audio-source".to_owned(), path(audio)),
            ]),
            output_path: path(&output),
            video_codec: Some("vp9".into()),
            audio_codec: Some("aac".into()),
            include_audio: true,
            ..request
        };
        (output, run(encoders, request))
    }

    /// Runs `request` on this thread with `encoders` and the CPU renderer.
    fn run(
        encoders: &Arc<Encoders>,
        request: crate::ExportRequest,
    ) -> Result<ExportOutcome, Alpha2Error> {
        run_on(encoders, request, crate::RendererMode::Cpu)
    }

    fn run_on(
        encoders: &Arc<Encoders>,
        request: crate::ExportRequest,
        renderer: crate::RendererMode,
    ) -> Result<ExportOutcome, Alpha2Error> {
        run_decoding(encoders, request, renderer, Arc::new(NoDecoders))
    }

    fn run_decoding(
        encoders: &Arc<Encoders>,
        request: crate::ExportRequest,
        renderer: crate::RendererMode,
        video_decoders: Arc<dyn VideoBackends>,
    ) -> Result<ExportOutcome, Alpha2Error> {
        let job = ExportJob {
            request,
            config: crate::EngineConfig {
                renderer,
                ..crate::EngineConfig::default()
            },
            fonts: Vec::new(),
            cancel: encoders.cancel.clone(),
            paused: Arc::default(),
            held: Arc::default(),
            budget: alpha2_host_pipeline::export::FrameBudget::new(1 << 30),
            progress: Arc::new(crate::session::Progress::new(Arc::new(Quiet))),
        };
        let media = MediaBackends {
            video_decoders,
            audio_decoders: Arc::new(alpha2_host_media::audio_stream::WithPcm(NoDecoders)),
            video_encoders: Arc::clone(encoders) as Arc<dyn VideoEncoders>,
            audio_encoders: Arc::clone(encoders) as Arc<dyn AudioEncoders>,
        };
        export(&job, &media)
    }

    fn opened(encoders: &Encoders) -> (Vec<bool>, usize) {
        (
            encoders.video_opened.lock().expect("lock").clone(),
            encoders
                .audio_opened
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    #[test]
    fn an_export_whose_late_composition_cannot_draw_fails_before_its_first_frame() {
        let second = alpha2_time::TICKS_PER_SECOND;
        let white = json!({"type": "fill", "paint": {"type": "solid",
            "color": {"red": 1, "green": 1, "blue": 1, "alpha": 1}}});
        let project = json!({
            "schema_version": 1, "id": "late", "name": "Late",
            "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
            "sources": [{"id": "white", "kind": "generated", "generator": white}],
            "compositions": [{"id": "g", "nodes": [{"id": "clip", "op": {"type": "clip"}}]}],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
                {"id": "early", "source_id": "white",
                    "timeline_range": {"start": 0, "end": 9 * second},
                    "source_range": {"start": 0, "end": 9 * second}},
                {"id": "late", "source_id": "white", "composition": {"id": "g"},
                    "timeline_range": {"start": 9 * second, "end": 10 * second},
                    "source_range": {"start": 0, "end": second}}
            ]}]}
        });
        let output =
            std::env::temp_dir().join(format!("alpha2-mobile-{}-late.mp4", std::process::id()));
        let _ = std::fs::remove_file(&output);
        let encoders = Arc::new(Encoders::default());
        let outcome = run(
            &encoders,
            crate::ExportRequest {
                project_json: project.to_string(),
                output_path: output.to_string_lossy().into_owned(),
                video_codec: Some("h264".into()),
                include_audio: false,
                ..crate::ExportRequest::default()
            },
        );
        assert!(
            matches!(&outcome, Err(Alpha2Error::Failed { code, .. })
                if code == "INCOMPLETE_COMPOSITION"),
            "{outcome:?}"
        );
        assert_eq!(opened(&encoders), (vec![], 0), "no encoder opened");
        assert!(!output.exists());
    }

    #[test]
    fn an_export_draws_a_built_in_generator_and_refuses_one_that_is_not_registered() {
        let second = alpha2_time::TICKS_PER_SECOND;
        let project = |generator: &str| {
            json!({
                "schema_version": 1, "id": "generated", "name": "Generated",
                "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
                "sources": [{"id": "made", "kind": "generated", "generator": {"type": "effect",
                    "effect": {"id": generator, "version": 1}}}],
                "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
                    {"id": "clip", "source_id": "made",
                        "timeline_range": {"start": 0, "end": second},
                        "source_range": {"start": 0, "end": second}}
                ]}]}
            })
        };
        let export = |name: &str, generator: &str| {
            let output = std::env::temp_dir()
                .join(format!("alpha2-mobile-{}-{name}.mp4", std::process::id()));
            let _ = std::fs::remove_file(&output);
            let encoders = Arc::new(Encoders::default());
            let outcome = run(
                &encoders,
                crate::ExportRequest {
                    project_json: project(generator).to_string(),
                    output_path: output.to_string_lossy().into_owned(),
                    video_codec: Some("h264".into()),
                    include_audio: false,
                    ..crate::ExportRequest::default()
                },
            );
            let written = output.exists();
            let _ = std::fs::remove_file(&output);
            (outcome, written)
        };
        let (outcome, written) = export("host-generator", "studio.sparkle");
        assert!(
            matches!(&outcome, Err(Alpha2Error::Failed { reason, .. })
                if reason.contains("studio.sparkle@1")),
            "{outcome:?}"
        );
        assert!(!written, "a refused export leaves no output");
        let (outcome, written) = export("builtin-generator", "alpha2.generator.grid");
        outcome.expect("a built-in generator exports");
        assert!(written);
    }

    fn generated_project(generator: &str) -> String {
        let second = alpha2_time::TICKS_PER_SECOND;
        json!({
            "schema_version": 1, "id": "generated", "name": "Generated",
            "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
            "sources": [{"id": "made", "kind": "generated", "generator": {"type": "effect",
                "effect": {"id": generator, "version": 1}}}],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
                {"id": "clip", "source_id": "made",
                    "timeline_range": {"start": 0, "end": second / 3},
                    "source_range": {"start": 0, "end": second / 3}}
            ]}]}
        })
        .to_string()
    }

    fn runtime_generator(id: &str, body: &str) -> String {
        json!([{"id": id, "version": 1, "kind": "generator", "wgslBody": body}]).to_string()
    }

    const FLAT: &str = "fn generate(uv: vec2f) -> vec4f { return vec4f(uv.x, uv.y, 0.5, 1.0); }";

    fn export_generated(
        name: &str,
        generator: &str,
        effects_json: Option<String>,
        renderer: crate::RendererMode,
    ) -> (Result<ExportOutcome, Alpha2Error>, bool) {
        let output =
            std::env::temp_dir().join(format!("alpha2-mobile-{}-{name}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&output);
        let outcome = run_on(
            &Arc::new(Encoders::default()),
            crate::ExportRequest {
                project_json: generated_project(generator),
                output_path: output.to_string_lossy().into_owned(),
                video_codec: Some("h264".into()),
                include_audio: false,
                effects_json,
                ..crate::ExportRequest::default()
            },
            renderer,
        );
        let written = output.exists();
        let _ = std::fs::remove_file(&output);
        (outcome, written)
    }

    fn on_a_gpu(
        drawn: (Result<ExportOutcome, Alpha2Error>, bool),
    ) -> Option<(Result<ExportOutcome, Alpha2Error>, bool)> {
        if let (Err(Alpha2Error::GpuInitFailed { reason }), _) = &drawn {
            alpha2_test_support::skip!(alpha2_test_support::Capability::GpuRenderer, "{reason}");
            return None;
        }
        Some(drawn)
    }

    fn passes_of_a_held_picture(
        name: &str,
        (width, height): (u32, u32),
        frames: i64,
        blurred: bool,
    ) -> Option<(u64, std::time::Duration)> {
        let end = frames * alpha2_time::TICKS_PER_SECOND / 30;
        let constant = |value: serde_json::Value| json!({"mode": "constant", "value": value});
        let radius = constant(json!({"type": "float", "value": 0.05}));
        let mut clip = json!({"id": "c", "source_id": "s",
            "timeline_range": {"start": 0, "end": end}, "source_range": {"start": 0, "end": end}});
        if blurred {
            clip["composition"] = json!({"id": "blur"});
        }
        let project = json!({
            "schema_version": 1, "id": "held", "name": "Held",
            "settings": {"width": width, "height": height,
                         "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
            "sources": [{"id": "s", "kind": "generated", "generator": {"type": "shapes", "items": [
                {"type": "rectangle", "center": constant(json!({"x": 0.5, "y": 0.5})),
                 "size": constant(json!({"x": 0.4, "y": 0.4}))},
                {"type": "fill", "paint": constant(json!("#ffffff"))}]}}],
            "compositions": [{"id": "blur", "output": "e", "nodes": [
                {"id": "clip", "op": {"type": "clip"}},
                {"id": "e", "op": {"type": "effect", "input": "clip", "effect": {
                    "id": "alpha2.effect.gaussian-blur", "version": 1,
                    "params": {"radius": radius}}}}]}],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [clip]}]}
        });
        let output =
            std::env::temp_dir().join(format!("alpha2-mobile-{}-{name}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&output);
        let started = std::time::Instant::now();
        let outcome = run_on(
            &Arc::new(Encoders::default()),
            crate::ExportRequest {
                project_json: project.to_string(),
                output_path: output.to_string_lossy().into_owned(),
                video_codec: Some("h264".into()),
                include_audio: false,
                ..crate::ExportRequest::default()
            },
            crate::RendererMode::Gpu,
        );
        let took = started.elapsed();
        let _ = std::fs::remove_file(&output);
        on_a_gpu((outcome, true))?.0.expect("export");
        let passes = hooks::PASSES.lock().expect("lock").remove(&output);
        Some((passes.expect("drawn by the GPU"), took))
    }

    #[test]
    fn a_held_blurred_picture_is_drawn_once() {
        let passes = |frames| passes_of_a_held_picture("held", (320, 180), frames, true);
        let (Some((one, _)), Some((ten, _))) = (passes(1), passes(10)) else {
            return;
        };
        assert!(ten <= one + 9, "{one} passes for one frame, {ten} for ten");
    }

    #[test]
    fn an_export_does_not_read_what_a_cover_hides() {
        let directory =
            std::env::temp_dir().join(format!("alpha2-mobile-{}-covered", std::process::id()));
        std::fs::create_dir_all(&directory).expect("a directory");
        let broken = directory.join("broken.jpg");
        std::fs::write(&broken, b"not a picture").expect("a file");
        let asset = |path: &Path| path.to_string_lossy().into_owned();
        let export = |width: u32| {
            let track = |id: &str| {
                json!({"id": id, "name": id, "kind": "video", "clips": [{
                    "id": id, "source_id": id,
                    "timeline_range": {"start": 0, "end": 12_000},
                    "source_range": {"start": 0, "end": 12_000}}]})
            };
            let source = |id: &str| json!({"id": id, "kind": "image", "locator": id});
            let output = directory.join("covered.mp4");
            run_on(
                &Arc::new(Encoders::default()),
                crate::ExportRequest {
                    project_json: json!({
                        "schema_version": 1, "id": "p", "name": "P",
                        "settings": {"width": width, "height": 48,
                                     "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
                        "sources": [source("under"), source("cover")],
                        "timeline": {"tracks": [track("under"), track("cover")]}
                    })
                    .to_string(),
                    assets: HashMap::from([
                        ("under".to_owned(), asset(&broken)),
                        (
                            "cover".to_owned(),
                            asset(&alpha2_test_support::corpus("icc-display-p3.jpg")),
                        ),
                    ]),
                    output_path: asset(&output),
                    video_codec: Some("h264".into()),
                    include_audio: false,
                    overwrite: true,
                    ..crate::ExportRequest::default()
                },
                crate::RendererMode::Cpu,
            )
        };
        let covered = export(64);
        let bordered = export(66);
        let _ = std::fs::remove_dir_all(&directory);
        covered.expect("the broken file is hidden");
        assert!(bordered.is_err(), "control: it shows beside the picture");
    }

    #[test]
    #[ignore = "a measurement"]
    fn the_cost_of_a_held_blurred_picture() {
        let frame = |blurred| {
            let took = |frames| {
                passes_of_a_held_picture("cost", (1920, 1080), frames, blurred)
                    .expect("a GPU")
                    .1
            };
            took(2);
            (took(91).saturating_sub(took(1))).as_secs_f64() * 1_000.0 / 90.0
        };
        println!(
            "ms a frame: {:.2} blurred, {:.2} not",
            frame(true),
            frame(false)
        );
    }

    #[test]
    fn an_export_draws_a_runtime_generator_it_defines() {
        let Some((outcome, written)) = on_a_gpu(export_generated(
            "runtime-generator",
            "studio.flat",
            Some(runtime_generator("studio.flat", FLAT)),
            crate::RendererMode::Gpu,
        )) else {
            return;
        };
        outcome.expect("a defined runtime generator exports");
        assert!(written);
        let (outcome, written) = export_generated(
            "undefined-generator",
            "studio.flat",
            None,
            crate::RendererMode::Gpu,
        );
        assert!(
            matches!(&outcome, Err(Alpha2Error::Failed { reason, .. })
                if reason.contains("studio.flat@1")),
            "{outcome:?}"
        );
        assert!(!written);
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn an_export_whose_device_is_lost_says_so() {
        crate::own_process::in_own_process(|| {
            for submissions in [1, 5] {
                let devices = crate::lossy::LossyDevices::default();
                devices.lose_next_after(submissions);
                let export = || {
                    export_generated(
                        &format!("lost-{submissions}"),
                        "alpha2.generator.grid",
                        None,
                        crate::RendererMode::Gpu,
                    )
                };
                let Some((outcome, written)) = on_a_gpu(devices.during(export)) else {
                    return;
                };
                if devices.count() == 0 {
                    alpha2_test_support::skip!(
                        alpha2_test_support::Capability::Vulkan,
                        "no Vulkan 1.2 device"
                    );
                    return;
                }
                assert!(
                    matches!(&outcome, Err(Alpha2Error::Failed { code, .. })
                    if code == "GPU_DEVICE_LOST"),
                    "lost after {submissions} submissions: {outcome:?}"
                );
                assert!(!written);
            }
        });
    }

    #[test]
    fn a_runtime_effect_that_does_not_compile_fails_the_request_that_draws_it() {
        let broken = || {
            Some(runtime_generator(
                "studio.broken",
                "fn generate(uv: vec2f) -> vec4f { return nothing; }",
            ))
        };
        let Some((outcome, written)) = on_a_gpu(export_generated(
            "broken-generator",
            "studio.broken",
            broken(),
            crate::RendererMode::Gpu,
        )) else {
            return;
        };
        match &outcome {
            Err(Alpha2Error::Failed { code, reason, .. }) => {
                assert_eq!(code, "EFFECT_ERROR");
                assert!(
                    reason.starts_with(
                        "project requires effect studio.broken@1, but its shader registration \
                         failed: "
                    ) && reason.contains("nothing"),
                    "{reason}"
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(!written);
        let (outcome, written) = export_generated(
            "broken-not-drawn",
            "alpha2.generator.grid",
            broken(),
            crate::RendererMode::Gpu,
        );
        outcome.expect("a project that does not draw the broken effect exports");
        assert!(written);
    }

    #[test]
    fn the_cpu_renderer_refuses_a_runtime_effect_the_project_draws() {
        let (outcome, written) = export_generated(
            "cpu-runtime-generator",
            "studio.flat",
            Some(runtime_generator("studio.flat", FLAT)),
            crate::RendererMode::Cpu,
        );
        assert!(
            matches!(&outcome, Err(Alpha2Error::Failed { code, reason, .. })
                if code == "EFFECT_ERROR"
                    && reason.ends_with("the CPU renderer runs no runtime WGSL effects")),
            "{outcome:?}"
        );
        assert!(!written);
    }

    #[test]
    fn effects_defined_twice_differently_are_refused_before_anything_opens() {
        let twice = json!([
            {"id": "studio.flat", "version": 1, "kind": "generator", "wgslBody": FLAT},
            {"id": "studio.flat", "version": 1, "kind": "generator",
                "wgslBody": "fn generate(uv: vec2f) -> vec4f { return vec4f(1.0); }"}
        ])
        .to_string();
        let (outcome, written) = export_generated(
            "twice",
            "studio.flat",
            Some(twice),
            crate::RendererMode::Cpu,
        );
        assert!(
            matches!(&outcome, Err(Alpha2Error::InvalidInput { problems })
                if problems == &["effects defines studio.flat@1 twice, differently"]),
            "{outcome:?}"
        );
        assert!(!written);
    }

    #[test]
    fn a_dropped_alpha_reads_as_the_desktop_reports_it() {
        let dropped = alpha2_host_media::video_stream::DroppedLayer {
            code: "alpha-dropped",
            reason: "alpha in an HEVC auxiliary layer is not decoded".into(),
        };
        let source = SourceId::new("overlay").expect("id");
        let mut notes = DrawNotes::default();
        notes.drew(
            &std::collections::BTreeMap::from([(source, dropped)]),
            &TextTextures::new(),
        );
        assert_eq!(
            serde_json::Value::Array(notes.decode.entries()),
            json!([{
                "type": "layerDropped",
                "code": "alpha-dropped",
                "source": "overlay",
                "reason": "alpha in an HEVC auxiliary layer is not decoded",
            }])
        );
    }

    #[test]
    fn only_a_failed_hardware_video_encoder_is_retried_in_software() {
        let wav =
            std::env::temp_dir().join(format!("alpha2-mobile-retry-{}.wav", std::process::id()));
        silence(&wav);

        let encoders = Arc::new(Encoders {
            hardware_fails_at: Some(5),
            ..Encoders::default()
        });
        let (output, outcome) = export_with(&encoders, "hardware", &wav);
        let report: serde_json::Value =
            serde_json::from_str(&outcome.expect("exported").report_json).expect("report");
        assert_eq!(report["softwareRetry"], true);
        assert_eq!(report["audioBitrate"], 128_000);
        assert_eq!(report["decodeDiagnostics"], json!([]));
        assert_eq!(report["gpuUnavailable"], serde_json::Value::Null);
        assert_eq!(report["hardwareEncoder"], false);
        assert_eq!(opened(&encoders), (vec![false, true], 2));
        let _ = std::fs::remove_file(output);

        let encoders = Arc::new(Encoders {
            audio_fails: true,
            ..Encoders::default()
        });
        let (output, outcome) = export_with(&encoders, "audio", &wav);
        assert!(
            matches!(&outcome, Err(Alpha2Error::Failed { code, reason, .. })
                if code == "ENCODE_ERROR" && reason.contains("audio session")),
            "{outcome:?}"
        );
        assert_eq!(opened(&encoders), (vec![false], 1));
        assert!(!output.exists());

        let encoders = Arc::new(Encoders::default());
        let target =
            std::env::temp_dir().join(format!("alpha2-mobile-{}-publish.mkv", std::process::id()));
        alpha2_host_media::partial::hooks::FAIL_PUBLISH_TO
            .with_borrow_mut(|fail| *fail = Some((target.clone(), 28)));
        let (output, outcome) = export_with(&encoders, "publish", &wav);
        alpha2_host_media::partial::hooks::FAIL_PUBLISH_TO.with_borrow_mut(|fail| *fail = None);
        let kept = match outcome {
            Err(Alpha2Error::OutputPublishFailed {
                kept_path: Some(kept),
                ..
            }) => PathBuf::from(kept),
            other => panic!("{other:?}"),
        };
        assert!(kept.exists(), "{}", kept.display());
        assert!(!output.exists());
        assert_eq!(opened(&encoders), (vec![false], 1));
        let _ = std::fs::remove_file(kept);
        let _ = std::fs::remove_file(wav);
    }

    #[test]
    fn a_cancel_during_the_retry_on_software_is_a_cancel() {
        let encoders = Arc::new(Encoders {
            hardware_fails_at: Some(5),
            software: Software::IsCancelled,
            ..Encoders::default()
        });
        let request = crate::ExportRequest {
            video_codec: Some("vp9".into()),
            ..crate::ExportRequest::default()
        };
        let cancelled = export_tone(&encoders, &temp_output("retry-cancel.mkv"), request);
        assert!(
            matches!(cancelled, Err(Alpha2Error::Aborted)),
            "{cancelled:?}"
        );
    }

    #[test]
    fn a_broken_hardware_encoder_without_a_software_one_is_the_reason_of_the_failure() {
        let encoders = Arc::new(Encoders {
            hardware_fails_at: Some(5),
            software: Software::IsMissing,
            ..Encoders::default()
        });
        let output = temp_output("hardware-only.mkv");
        let request = crate::ExportRequest {
            video_codec: Some("vp9".into()),
            ..crate::ExportRequest::default()
        };
        let failed = export_tone(&encoders, &output, request);
        let Err(Alpha2Error::EncodersRefused { reason, refusals }) = &failed else {
            panic!("{failed:?}");
        };
        let (broken, absent) = reason.split_once("; ").expect("both reasons");
        assert!(broken.ends_with("the hardware session broke"), "{reason}");
        assert_eq!(absent, "this system lists no software VP9 encoder");
        let listed = refusals
            .iter()
            .map(|refusal| (refusal.hardware_accelerated, refusal.reason.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(listed, [(true, broken), (false, absent)]);
        assert_eq!(*encoders.video_opened.lock().expect("lock"), [false, true]);
    }

    #[test]
    fn an_explicit_range_of_an_empty_timeline_exports() {
        let second = alpha2_time::TICKS_PER_SECOND;
        let exported = |start_ticks, end_ticks| {
            let output = temp_output("empty-timeline.mkv");
            let request = crate::ExportRequest {
                project_json: json!({
                    "schema_version": 1, "id": "p", "name": "P",
                    "settings": {"width": 64, "height": 36, "frame_rate": {"num": 30, "den": 1},
                        "sample_rate": 48000},
                    "sources": [], "timeline": {"tracks": []}
                })
                .to_string(),
                output_path: output.to_string_lossy().into_owned(),
                video_codec: Some("vp9".into()),
                start_ticks,
                end_ticks,
                ..crate::ExportRequest::default()
            };
            let outcome = run_decoding(
                &Arc::new(Encoders::default()),
                request,
                crate::RendererMode::Cpu,
                Arc::new(NoDecoders),
            );
            let _ = std::fs::remove_file(output);
            outcome.map(|outcome| {
                let report: serde_json::Value =
                    serde_json::from_str(&outcome.report_json).expect("report");
                report["frames"].clone()
            })
        };
        assert_eq!(
            exported(Some(second), Some(3 * second)).expect("exports"),
            json!(60)
        );
        let before_zero = exported(Some(-5), Some(second));
        assert!(
            matches!(&before_zero, Err(Alpha2Error::InvalidInput { problems })
                if problems == &["startTicks must be 0 or more"]),
            "{before_zero:?}"
        );
        for (start, end) in [(None, None), (Some(0), None), (None, Some(second))] {
            let answer = exported(start, end);
            assert!(
                matches!(&answer, Err(Alpha2Error::InvalidInput { problems })
                    if problems == &["the timeline is empty"]),
                "{answer:?}"
            );
        }
    }

    fn grid_project(width: u32, height: u32) -> String {
        let second = alpha2_time::TICKS_PER_SECOND;
        json!({
            "schema_version": 1, "id": "grid", "name": "Grid",
            "settings": {"width": width, "height": height, "frame_rate": {"num": 30, "den": 1},
                "sample_rate": 48000},
            "sources": [{"id": "made", "kind": "generated", "generator": {"type": "effect",
                "effect": {"id": "alpha2.generator.grid", "version": 1}}}],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
                {"id": "clip", "source_id": "made",
                    "timeline_range": {"start": 0, "end": second},
                    "source_range": {"start": 0, "end": second}}
            ]}]}
        })
        .to_string()
    }

    fn export_grid(
        name: &str,
        request: crate::ExportRequest,
    ) -> (Arc<Encoders>, Result<serde_json::Value, Alpha2Error>) {
        let output =
            std::env::temp_dir().join(format!("alpha2-mobile-{}-{name}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&output);
        let encoders = Arc::new(Encoders::default());
        let outcome = run(
            &encoders,
            crate::ExportRequest {
                project_json: grid_project(64, 48),
                output_path: output.to_string_lossy().into_owned(),
                video_codec: request.video_codec.clone().or_else(|| Some("h264".into())),
                include_audio: false,
                ..request
            },
        );
        let _ = std::fs::remove_file(&output);
        let report = outcome.map(|outcome| {
            serde_json::from_str::<serde_json::Value>(&outcome.report_json).expect("report")
        });
        (encoders, report)
    }

    #[test]
    fn an_export_at_another_rate_has_that_many_frames() {
        let (encoders, report) = export_grid(
            "rate",
            crate::ExportRequest {
                frame_rate: Some(crate::FrameRateValue { num: 24, den: 1 }),
                ..crate::ExportRequest::default()
            },
        );
        let report = report.expect("exported");
        assert_eq!(report["frames"], 24);
        assert_eq!(report["frameRate"], json!({"num": 24, "den": 1}));
        let configs = encoders.video_configs.lock().expect("lock");
        assert_eq!(
            configs[0].frame_rate,
            alpha2_time::FrameRate::new(24, 1).expect("rate")
        );
        let (_, report) = export_grid("project-rate", crate::ExportRequest::default());
        assert_eq!(report.expect("exported")["frames"], 30);
        let (encoders, refused) = export_grid(
            "zero-rate",
            crate::ExportRequest {
                frame_rate: Some(crate::FrameRateValue { num: 30, den: 0 }),
                ..crate::ExportRequest::default()
            },
        );
        assert!(
            matches!(&refused, Err(Alpha2Error::InvalidInput { problems })
                if problems[0].starts_with("frameRate: ")),
            "{refused:?}"
        );
        assert_eq!(opened(&encoders), (vec![], 0));
    }

    #[test]
    fn an_explicit_bitrate_is_applied_or_reported_as_applied() {
        let (encoders, report) = export_grid(
            "explicit",
            crate::ExportRequest {
                video_quality: Some(crate::VideoQuality::Explicit {
                    bitrate: 2_000_000,
                    mode: Some("constant".into()),
                    quantizer: None,
                }),
                ..crate::ExportRequest::default()
            },
        );
        let report = report.expect("exported");
        let rate = encoders.video_configs.lock().expect("lock")[0].rate;
        assert_eq!(
            rate,
            alpha2_media::VideoRateControl {
                bitrate: 2_000_000,
                mode: alpha2_media::BitrateMode::Constant,
                quantizer: None,
            }
        );
        assert_eq!(
            report["videoRateControl"],
            json!({"bitrate": 2_000_000, "mode": "constant", "quantizer": null, "level": null,
                "applied": "bitrate"})
        );
        assert_eq!(report["audioRateControl"], serde_json::Value::Null);

        let (encoders, report) = export_grid(
            "level",
            crate::ExportRequest {
                video_quality: Some(crate::VideoQuality::Level {
                    level: "low".into(),
                }),
                ..crate::ExportRequest::default()
            },
        );
        let expected = alpha2_media::resolve_video_rate_control(
            alpha2_media::VideoCodec::H264,
            64,
            48,
            alpha2_time::FrameRate::new(30, 1).expect("rate"),
            alpha2_media::QualityLevel::Low,
        )
        .expect("resolves");
        assert_eq!(
            encoders.video_configs.lock().expect("lock")[0].rate,
            expected
        );
        assert_eq!(
            report.expect("exported")["videoRateControl"]["level"],
            "low"
        );

        let wav =
            std::env::temp_dir().join(format!("alpha2-mobile-bitrate-{}.wav", std::process::id()));
        silence(&wav);
        let encoders = Arc::new(Encoders::default());
        let (output, outcome) = export_with_request(
            &encoders,
            "audio-bitrate",
            &wav,
            crate::ExportRequest {
                audio_quality: Some(crate::AudioQuality::Explicit { bitrate: 96_000 }),
                ..crate::ExportRequest::default()
            },
        );
        let report: serde_json::Value =
            serde_json::from_str(&outcome.expect("exported").report_json).expect("report");
        assert_eq!(
            encoders.audio_configs.lock().expect("lock")[0].bitrate,
            96_000
        );
        assert_eq!(
            report["audioRateControl"],
            json!({"bitrate": 96_000, "level": null})
        );
        assert_eq!(report["audioBitrate"], 128_000, "the encoder's own rate");
        let _ = std::fs::remove_file(output);
        let _ = std::fs::remove_file(wav);
    }

    #[test]
    fn a_bad_quality_is_refused_before_an_encoder_opens() {
        let (encoders, refused) = export_grid(
            "bad-audio-quality",
            crate::ExportRequest {
                audio_quality: Some(crate::AudioQuality::Level {
                    level: "loud".into(),
                }),
                ..crate::ExportRequest::default()
            },
        );
        assert!(
            matches!(&refused, Err(Alpha2Error::InvalidInput { problems })
                if problems[0].starts_with("audioQuality: ")),
            "{refused:?}"
        );
        assert_eq!(opened(&encoders), (vec![], 0));
    }

    #[test]
    fn a_ten_bit_export_hands_p010_to_an_hevc_encoder_and_is_refused_for_h264() {
        let (encoders, report) = export_grid(
            "ten-bit",
            crate::ExportRequest {
                video_codec: Some("hevc".into()),
                bit_depth: Some(10),
                ..crate::ExportRequest::default()
            },
        );
        let report = report.expect("exported");
        assert_eq!(report["bitDepth"], 10);
        let layout = encoders.video_configs.lock().expect("lock")[0].layout;
        assert_eq!(
            layout,
            alpha2_media::PixelLayout {
                bit_depth: alpha2_media::BitDepth::Ten,
                ..alpha2_media::PixelLayout::YUV420P
            }
            .as_p010()
        );

        let (encoders, report) = export_grid(
            "eight-bit",
            crate::ExportRequest {
                video_codec: Some("hevc".into()),
                ..crate::ExportRequest::default()
            },
        );
        assert_eq!(report.expect("exported")["bitDepth"], 8);
        assert_eq!(
            encoders.video_configs.lock().expect("lock")[0].layout,
            alpha2_media::PixelLayout::YUV420P
        );

        let (encoders, refused) = export_grid(
            "ten-bit-h264",
            crate::ExportRequest {
                bit_depth: Some(10),
                ..crate::ExportRequest::default()
            },
        );
        assert!(
            matches!(&refused, Err(Alpha2Error::InvalidInput { problems })
                if problems[0].starts_with("bitDepth: ")),
            "{refused:?}"
        );
        assert_eq!(opened(&encoders), (vec![], 0));
    }

    fn tone_wav(path: &Path) {
        let frames: u32 = 48_000;
        let bytes = frames * 4;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + bytes).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend([1, 0, 2, 0]);
        wav.extend(48_000_u32.to_le_bytes());
        wav.extend(192_000_u32.to_le_bytes());
        wav.extend([4, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(bytes.to_le_bytes());
        for index in 0..frames {
            let phase = f64::from(index % 48) / 48.0;
            let value = (0.1 * (phase * std::f64::consts::TAU).sin() * 32_767.0).round();
            #[expect(clippy::cast_possible_truncation, reason = "within 16 bits")]
            let sample = (value as i16).to_le_bytes();
            wav.extend(sample);
            wav.extend(sample);
        }
        std::fs::write(path, wav).expect("wav");
    }

    #[test]
    fn a_normalized_export_reports_its_loudness_at_the_target() {
        let wav =
            std::env::temp_dir().join(format!("alpha2-mobile-tone-{}.wav", std::process::id()));
        tone_wav(&wav);
        let encoders = Arc::new(Encoders::default());
        let (output, outcome) = export_with_request(
            &encoders,
            "loudness",
            &wav,
            crate::ExportRequest {
                loudness: Some(crate::LoudnessTarget {
                    target_lufs: -16.0,
                    true_peak_ceiling_dbtp: None,
                }),
                ..crate::ExportRequest::default()
            },
        );
        let report: serde_json::Value =
            serde_json::from_str(&outcome.expect("exported").report_json).expect("report");
        let loudness = &report["loudness"];
        assert_eq!(loudness["targetLufs"], -16.0);
        assert_eq!(loudness["truePeakCeilingDbtp"], -1.0);
        assert!(loudness["applied"]["gainDb"].as_f64().expect("gain") > 0.0);
        let output_lufs = loudness["output"]["integratedLufs"]
            .as_f64()
            .expect("output");
        assert!((output_lufs - -16.0).abs() < 0.5, "{loudness}");
        let _ = std::fs::remove_file(output);

        let (output, outcome) = export_with(&Arc::new(Encoders::default()), "plain", &wav);
        let report: serde_json::Value =
            serde_json::from_str(&outcome.expect("exported").report_json).expect("report");
        assert_eq!(report["loudness"], serde_json::Value::Null);
        let _ = std::fs::remove_file(output);
        let _ = std::fs::remove_file(wav);

        let (encoders, refused) = export_grid(
            "loudness-without-audio",
            crate::ExportRequest {
                loudness: Some(crate::LoudnessTarget {
                    target_lufs: -16.0,
                    true_peak_ceiling_dbtp: None,
                }),
                ..crate::ExportRequest::default()
            },
        );
        assert!(
            matches!(&refused, Err(Alpha2Error::InvalidInput { problems })
                if problems[0].contains("includeAudio")),
            "{refused:?}"
        );
        assert_eq!(opened(&encoders), (vec![], 0));
    }

    fn temp_output(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("alpha2-mobile-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    fn export_tone(
        encoders: &Arc<Encoders>,
        output: &Path,
        request: crate::ExportRequest,
    ) -> Result<serde_json::Value, Alpha2Error> {
        let tests = crate::extract_cases::tests_dir();
        let wav = output.with_extension("tone.wav");
        tone_wav(&wav);
        let path = |path: &Path| path.to_string_lossy().into_owned();
        let outcome = run(
            encoders,
            crate::ExportRequest {
                project_json: std::fs::read_to_string(
                    tests.join("cases/host-audio-export-project.json"),
                )
                .expect("project"),
                assets: HashMap::from([
                    (
                        "image-source".to_owned(),
                        path(&tests.join("corpus/cross_topology_parity.png")),
                    ),
                    ("audio-source".to_owned(), path(&wav)),
                ]),
                output_path: path(output),
                ..request
            },
        );
        std::fs::remove_file(wav).expect("cleanup");
        outcome.map(|outcome| serde_json::from_str(&outcome.report_json).expect("report"))
    }

    fn float_samples(path: &Path) -> Vec<f32> {
        let mut reader = alpha2_container::open(path).expect("reads");
        let track = reader.tracks()[0].id;
        let mut samples = Vec::new();
        while let Some(packet) = reader.next_packet(track).expect("packet") {
            samples.extend(
                packet
                    .data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|bytes| f32::from_le_bytes(*bytes)),
            );
        }
        samples
    }

    fn stem(output: &Path) -> crate::StemRequest {
        crate::StemRequest {
            node: crate::AudioNode::Track { id: "audio".into() },
            tap: None,
            output_path: output.to_string_lossy().into_owned(),
            audio_codec: Some("pcm-f32".into()),
            audio_quality: None,
        }
    }

    #[test]
    fn an_export_without_video_has_one_audio_track() {
        for (name, codec) in [("sound.m4a", "aac"), ("sound.wav", "pcm-s16")] {
            let output = temp_output(name);
            let encoders = Arc::new(Encoders::default());
            let report = export_tone(
                &encoders,
                &output,
                crate::ExportRequest {
                    include_video: Some(false),
                    include_audio: true,
                    audio_codec: Some(codec.into()),
                    ..crate::ExportRequest::default()
                },
            )
            .unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(report["frames"], 0, "{name}");
            assert_eq!(report["videoCodec"], serde_json::Value::Null, "{name}");
            assert_eq!(report["audioCodec"], codec, "{name}");
            assert_eq!(
                opened(&encoders).0,
                Vec::<bool>::new(),
                "{name}: no video encoder"
            );
            let reader = alpha2_container::open(&output).expect("reads");
            assert_eq!(reader.tracks().len(), 1, "{name}");
            let track = &reader.tracks()[0];
            assert_eq!(track.kind, alpha2_container::TrackKind::Audio, "{name}");
            let audio = track.audio.as_ref().expect("audio");
            let frames = report["audioFrames"].as_u64().expect("frames");
            assert!(frames > 0, "{name}");
            if codec == "aac" {
                assert_eq!(audio.codec, alpha2_container::AudioCodec::Aac, "{name}");
                assert_eq!(report["audioEncoder"], "fake audio", "{name}");
            } else {
                assert_eq!(report["audioEncoder"], serde_json::Value::Null, "{name}");
                let bytes = std::fs::metadata(&output).expect("file").len();
                assert_eq!(bytes, 44 + frames * 4, "{name}");
            }
            std::fs::remove_file(output).expect("cleanup");
        }

        let output = temp_output("silent.wav");
        let refused = export_tone(
            &Arc::new(Encoders::default()),
            &output,
            crate::ExportRequest {
                include_video: Some(false),
                include_audio: true,
                bit_depth: Some(10),
                ..crate::ExportRequest::default()
            },
        );
        assert!(
            matches!(&refused, Err(Alpha2Error::InvalidInput { problems })
                if problems[0].starts_with("bitDepth describes the export's video")),
            "{refused:?}"
        );
    }

    #[test]
    fn a_stem_is_its_node_before_the_master() {
        let quiet = |output: &Path| crate::ExportRequest {
            include_video: Some(false),
            include_audio: true,
            audio_codec: Some("pcm-f32".into()),
            loudness: Some(crate::LoudnessTarget {
                target_lufs: -40.0,
                true_peak_ceiling_dbtp: None,
            }),
            stems: vec![stem(output)],
            ..crate::ExportRequest::default()
        };
        let (master, stem_path) = (temp_output("master.wav"), temp_output("stem.wav"));
        let report = export_tone(&Arc::new(Encoders::default()), &master, quiet(&stem_path))
            .expect("exported");
        let stems = report["stems"].as_array().expect("stems");
        assert_eq!(stems.len(), 1);
        assert_eq!(stems[0]["node"], json!({"track": "audio"}));
        assert_eq!(stems[0]["tap"], "post_fader");
        assert_eq!(stems[0]["audioCodec"], "pcm-f32");
        let (mixed, stemmed) = (float_samples(&master), float_samples(&stem_path));
        assert_eq!(mixed.len(), stemmed.len());
        let peak = |samples: &[f32]| {
            samples
                .iter()
                .fold(0.0_f32, |peak, value| peak.max(value.abs()))
        };
        assert!((peak(&stemmed) - 0.1).abs() < 1.0e-3, "{}", peak(&stemmed));
        assert!(
            peak(&mixed) < 0.05,
            "the master has the gain: {}",
            peak(&mixed)
        );
        std::fs::remove_file(&master).expect("cleanup");

        let video = temp_output("with-stem.mkv");
        let beside = temp_output("beside.wav");
        let report = export_tone(
            &Arc::new(Encoders::default()),
            &video,
            crate::ExportRequest {
                video_codec: Some("vp9".into()),
                audio_codec: Some("aac".into()),
                include_audio: true,
                stems: vec![stem(&beside)],
                ..crate::ExportRequest::default()
            },
        )
        .expect("exported with video");
        assert_eq!(report["stems"][0]["container"], "wav");
        assert_eq!(
            float_samples(&beside),
            stemmed,
            "the same stem beside a video"
        );
        for path in [video, beside, stem_path] {
            std::fs::remove_file(path).expect("cleanup");
        }
    }

    #[test]
    fn a_main_output_that_fails_to_seal_leaves_no_stem_behind() {
        let encoders = Arc::new(Encoders {
            audio_finish_fails: true,
            ..Encoders::default()
        });
        for (name, include_video) in [("sealed.mkv", true), ("sealed.m4a", false)] {
            let (main, beside) = (temp_output(name), temp_output(&format!("{name}.stem.wav")));
            let failed = export_tone(
                &encoders,
                &main,
                crate::ExportRequest {
                    include_video: Some(include_video),
                    video_codec: include_video.then(|| "vp9".into()),
                    include_audio: true,
                    audio_codec: Some("aac".into()),
                    stems: vec![stem(&beside)],
                    ..crate::ExportRequest::default()
                },
            );
            let (main_left, stem_left) = (main.exists(), beside.exists());
            for path in [&main, &beside] {
                let _ = std::fs::remove_file(path);
            }
            assert!(failed.is_err(), "{name}: {failed:?}");
            assert!(
                !main_left && !stem_left,
                "{name}: after {failed:?} the main output is left {main_left}, the stem {stem_left}"
            );
        }
    }

    #[test]
    fn a_move_that_fails_after_a_stem_names_the_stems_already_in_place() {
        let encoders = Arc::new(Encoders::default());
        for (name, include_video) in [("placed.mkv", true), ("placed.m4a", false)] {
            let main = temp_output(name);
            let stems = [
                temp_output(&format!("{name}.first.wav")),
                temp_output(&format!("{name}.second.wav")),
            ];
            for (failing, placed) in [(&main, &stems[..]), (&stems[1], &stems[..1])] {
                alpha2_host_media::partial::hooks::FAIL_PUBLISH_TO
                    .with_borrow_mut(|fail| *fail = Some((failing.clone(), 28)));
                let failed = export_tone(
                    &encoders,
                    &main,
                    crate::ExportRequest {
                        include_video: Some(include_video),
                        video_codec: include_video.then(|| "vp9".into()),
                        include_audio: true,
                        audio_codec: Some("aac".into()),
                        stems: stems.iter().map(|path| stem(path)).collect(),
                        ..crate::ExportRequest::default()
                    },
                );
                alpha2_host_media::partial::hooks::FAIL_PUBLISH_TO
                    .with_borrow_mut(|fail| *fail = None);
                let left: Vec<bool> = stems.iter().map(|path| path.exists()).collect();
                let main_left = main.exists();
                for path in stems.iter().chain([&main]) {
                    let _ = std::fs::remove_file(path);
                }
                let (reason, kept) = match failed {
                    Err(Alpha2Error::OutputPublishFailed { reason, kept_path }) => {
                        (reason, kept_path)
                    }
                    other => panic!("{name}: {other:?}"),
                };
                if let Some(kept) = kept {
                    let _ = std::fs::remove_file(kept);
                }
                let listed = placed
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                assert!(
                    reason.ends_with(&format!("; already in place: {listed}")),
                    "{name}: {reason}"
                );
                assert!(!main_left, "{name}: the main output is in place");
                assert_eq!(
                    left,
                    stems
                        .iter()
                        .map(|path| placed.contains(path))
                        .collect::<Vec<_>>(),
                    "{name}: stems in place after {reason}"
                );
            }
        }
    }

    #[test]
    fn two_outputs_that_are_one_file_are_refused() {
        let output = temp_output("one.wav");
        let upper = PathBuf::from(output.to_string_lossy().to_uppercase());
        let other = temp_output("other.wav");
        let missing = crate::StemRequest {
            node: crate::AudioNode::Bus { id: "music".into() },
            ..stem(&temp_output("bus.wav"))
        };
        for (stems, include_audio, refusal) in [
            (
                vec![stem(&upper)],
                true,
                "stems[0].output: two outputs of the export write one file",
            ),
            (
                vec![stem(&other), stem(&other)],
                true,
                "stems[1].output: two outputs of the export write one file",
            ),
            (
                vec![missing],
                true,
                "stems[0].node: the project has no bus music",
            ),
            (
                vec![crate::StemRequest {
                    output_path: temp_output("stem.xyz").to_string_lossy().into_owned(),
                    audio_codec: None,
                    ..stem(&other)
                }],
                true,
                "stems[0].output: ",
            ),
            (
                vec![crate::StemRequest {
                    audio_codec: Some("aac".into()),
                    ..stem(&other)
                }],
                true,
                "stems[0].audioCodec: ",
            ),
            (vec![stem(&other); 33], true, "stems has 33 entries"),
            (
                vec![stem(&other)],
                false,
                "stems are written from the export's audio",
            ),
        ] {
            let encoders = Arc::new(Encoders::default());
            let refused = export_tone(
                &encoders,
                &output,
                crate::ExportRequest {
                    include_video: include_audio.then_some(false),
                    audio_codec: Some("pcm-f32".into()),
                    stems,
                    include_audio,
                    ..crate::ExportRequest::default()
                },
            );
            assert!(
                matches!(&refused, Err(Alpha2Error::InvalidInput { problems })
                    if problems[0].starts_with(refusal)),
                "{refusal}: {refused:?}"
            );
            assert_eq!(opened(&encoders), (vec![], 0), "{refusal}");
            assert!(!output.exists() && !other.exists(), "{refusal}");
        }
    }

    #[test]
    fn export_error_preserves_gpu_and_engine_codes_in_alpha2_error() {
        let source_failed = |error| ExportError::Source {
            source: SourceId::new("v").expect("id"),
            error: Box::new(error),
        };
        for (error, expected) in [
            (
                ExportError::Engine(EngineError::Render(
                    alpha2_render::RenderError::GpuDeviceLost,
                )),
                "GPU_DEVICE_LOST",
            ),
            (
                ExportError::Engine(EngineError::Render(alpha2_render::RenderError::GpuTimeout)),
                "GPU_TIMEOUT",
            ),
            (
                ExportError::Engine(EngineError::Render(
                    alpha2_render::RenderError::UnknownEffect,
                )),
                "EFFECT_ERROR",
            ),
            (
                ExportError::Render {
                    code: ErrorCode::GpuTimeout,
                    message: "timed out waiting on target".into(),
                },
                "GPU_TIMEOUT",
            ),
            (
                source_failed(SourceError::Decode(DecodeError::Gpu {
                    fault: alpha2_media::GpuFault::DeviceLost,
                    message: "the decoder's device is gone".into(),
                })),
                "GPU_DEVICE_LOST",
            ),
            (
                source_failed(SourceError::Coded {
                    code: "MISSING_INPUT",
                    message: "no file".into(),
                }),
                "MISSING_INPUT",
            ),
        ] {
            let of_a_source = matches!(error, ExportError::Source { .. });
            match export_error_to_alpha2(error) {
                Alpha2Error::Failed { code, reason, .. } => {
                    assert_eq!(code, expected);
                    assert_eq!(reason.starts_with("source v: "), of_a_source, "{reason}");
                }
                other => panic!("expected Failed({expected}), got {other:?}"),
            }
        }
    }
}
