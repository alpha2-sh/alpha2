//! The desktop host's audio windows: the shared windows of `alpha2-host-pipeline` over its
//! `FFmpeg` decoders, with typed pipeline failures.

use std::collections::HashMap;

use crate::error::HostPipelineError;
use crate::failure::ExportPhase;
use crate::heartbeat::{RequestSide, request_step};

use alpha2_engine::{AudioRenderer, EngineProject, ExportAudioWindow};
use alpha2_host_pipeline::audio_windows::{AudioWindowError, OpenAudio};
pub use alpha2_host_pipeline::audio_windows::{ByteBudget, audio_block_bytes};
#[cfg(test)]
pub use alpha2_host_pipeline::audio_windows::{append_audio_block, merge_sample_ranges};
use alpha2_host_pipeline::{AudioAhead, ProjectAudioError, SettledAudio};
use alpha2_media::{AudioBlock, CancelToken, EncodeError};
use alpha2_model::Project;
use alpha2_native::NativeAudioDecoder;

/// Windows over the desktop's `FFmpeg` audio decoders.
pub type WindowedAudioSources =
    alpha2_host_pipeline::audio_windows::WindowedAudioSources<NativeAudioDecoder>;

/// A window filled to a sample ends at most one block past it.
const AUDIO_DECODE_BLOCK_FRAMES: usize = 4_096;

/// Windows for `project`'s used audible sources at `sample_rate`; no decoder opens yet.
///
/// # Errors
/// Fails when a used source has no entry in `assets`.
pub fn windowed_audio_sources(
    project: &Project,
    assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
    sample_rate: u32,
    byte_budget: impl Into<ByteBudget>,
    decoding: std::sync::Arc<crate::recovery::ExportDecoding>,
) -> Result<WindowedAudioSources, HostPipelineError> {
    let mut paths = HashMap::new();
    for source in project
        .used_sources()
        .into_iter()
        .filter(|source| source.is_audible())
    {
        let path = assets.get(source.id.as_str()).ok_or_else(|| {
            HostPipelineError::missing_input(format!(
                "missing uploaded asset {}",
                source.id.as_str()
            ))
        })?;
        paths.insert(source.id.clone(), path.clone());
    }
    Ok(WindowedAudioSources::new(
        sample_rate,
        byte_budget,
        native_opener(paths, sample_rate, decoding),
    ))
}

/// Opens a source's stream through the export's decode policy, in blocks of at most
/// [`AUDIO_DECODE_BLOCK_FRAMES`].
pub fn native_opener(
    paths: HashMap<alpha2_media::SourceId, alpha2_host_media::remote::SourceLocation>,
    sample_rate: u32,
    decoding: std::sync::Arc<crate::recovery::ExportDecoding>,
) -> OpenAudio<NativeAudioDecoder> {
    std::sync::Arc::new(move |source, stream| {
        #[cfg(test)]
        crate::heartbeat::stall_when_injected("sound decoder open");
        let path = paths.get(source).ok_or_else(|| {
            AudioWindowError::MissingInput(format!("missing audio source {}", source.as_str()))
        })?;
        let mut decoder = crate::recovery::audio(
            NativeAudioDecoder::open_stream(path, sample_rate, stream)
                .map_err(AudioWindowError::Decode)?,
            source,
            path,
            &decoding,
        );
        decoder
            .set_block_frames(AUDIO_DECODE_BLOCK_FRAMES)
            .map_err(AudioWindowError::Decode)?;
        Ok(decoder)
    })
}

/// `error` as a typed [`HostPipelineError`].
pub fn window_error(error: AudioWindowError) -> HostPipelineError {
    match error {
        AudioWindowError::MissingInput(message) => HostPipelineError::missing_input(message),
        AudioWindowError::ResourceLimit(message) => crate::memory::resource_limit(message),
        AudioWindowError::Decode(error) => {
            HostPipelineError::from_error(error).with_phase(ExportPhase::Decode, None)
        }
        AudioWindowError::Broken(message) => HostPipelineError::new(message),
    }
}

impl From<ProjectAudioError> for HostPipelineError {
    fn from(error: ProjectAudioError) -> Self {
        match error {
            ProjectAudioError::Sources(error) => match error.downcast::<AudioWindowError>() {
                Ok(error) => window_error(*error),
                Err(error) => Self::new(error.to_string()),
            },
            ProjectAudioError::MissingSources(sources) => {
                Self::missing_input(format!("the audio mix is missing sources: {sources:?}"))
            }
            ProjectAudioError::Engine(error) => Self::from_error(error),
            error @ ProjectAudioError::Panicked(_) => Self::internal(error.to_string()),
            ProjectAudioError::Sink(EncodeError::Cancelled) => {
                Self::cancelled("the audio mix was cancelled")
            }
            ProjectAudioError::Sink(error) => Self::from_error(error),
            other => Self::new(other.to_string()),
        }
    }
}

/// Replays the settling history before project sample `at`, as steps of this thread's request.
///
/// # Errors
/// What decoding or mixing it met, a cancel, or a source without media.
pub fn settle_mix(
    renderer: &mut AudioRenderer,
    snapshot: &EngineProject,
    sources: &mut WindowedAudioSources,
    at: i64,
    cancel: &CancelToken,
) -> Result<SettledAudio, HostPipelineError> {
    let settled = alpha2_host_pipeline::settle_project_audio(
        renderer,
        snapshot,
        sources,
        at,
        cancel,
        || {
            request_step(RequestSide::Input, "audio windows");
            Ok::<_, HostPipelineError>(())
        },
    )?;
    if settled.missing_sources.is_empty() {
        Ok(settled)
    } else {
        Err(ProjectAudioError::MissingSources(settled.missing_sources).into())
    }
}

/// Starts the mix of a video export's sound on a thread of its own; `None` without sound.
///
/// # Errors
/// The thread cannot start.
pub fn export_sound(
    mix: Option<(AudioRenderer, WindowedAudioSources)>,
    snapshot: &EngineProject,
    window: ExportAudioWindow,
    cancel: &CancelToken,
) -> Result<Option<AudioAhead>, HostPipelineError> {
    mix.map(|(renderer, sources)| {
        AudioAhead::spawn(renderer, snapshot.clone(), sources, window, cancel)
    })
    .transpose()
    .map_err(Into::into)
}

/// The next block of `sound`, as a step of this thread's request.
///
/// # Errors
/// What decoding or mixing it met, a cancel, or a source without media.
pub fn next_export_block(
    sound: Option<&mut AudioAhead>,
    metrics: &mut crate::metrics::ExportMetrics,
) -> Result<AudioBlock, HostPipelineError> {
    request_step(RequestSide::Input, "audio windows");
    let started = std::time::Instant::now();
    let next = sound.map(AudioAhead::next_block).transpose()?.flatten();
    metrics.audio_wait += started.elapsed();
    let next = next.ok_or_else(|| HostPipelineError::new("the audio mix ended early"))?;
    metrics.audio_decode += next.decode;
    metrics.audio_mix += next.mix;
    metrics.peak_audio_window_bytes = metrics.peak_audio_window_bytes.max(next.peak_window_bytes);
    Ok(next.block)
}
