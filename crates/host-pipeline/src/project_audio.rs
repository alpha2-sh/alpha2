//! Offline project-audio mixing through `alpha2-engine`.

use std::time::{Duration, Instant};

use alpha2_audio::TransportState;
use alpha2_engine::{AudioRenderer, AudioSettling, AudioTap, EngineProject, ExportAudioWindow};
use alpha2_host_media::{DecodedAudioSources, LoudnessOutcome, LoudnessTarget};
use alpha2_media::{AudioBlockProvider, AudioBlockSink, CancelToken, EncodeError, SourceId};

/// Native offline project-audio render failure.
#[derive(Debug)]
#[non_exhaustive]
pub enum ProjectAudioError {
    /// Input channel count or length is invalid.
    InvalidInput,
    /// Sink rejected a block.
    Sink(EncodeError),
    /// The project could not be mixed at the requested configuration.
    Engine(alpha2_engine::EngineError),
    /// An audible clip needed media the caller had not decoded.
    MissingSources(Vec<SourceId>),
    /// The sources could not make ready what a block reads.
    Sources(Box<dyn std::error::Error + Send + Sync>),
    /// The thread that mixes ([`crate::AudioAhead`]) panicked, with this message.
    Panicked(String),
}

impl std::fmt::Display for ProjectAudioError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput => formatter.write_str("offline audio input is invalid"),
            Self::Sink(error) => write!(formatter, "offline audio sink failed: {error}"),
            Self::Engine(error) => write!(formatter, "offline audio rendering failed: {error}"),
            Self::Sources(error) => write!(formatter, "offline audio sources failed: {error}"),
            Self::Panicked(message) => write!(formatter, "the audio mix panicked: {message}"),
            Self::MissingSources(sources) => {
                write!(
                    formatter,
                    "offline audio is missing {} sources",
                    sources.len()
                )
            }
        }
    }
}

impl std::error::Error for ProjectAudioError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sink(error) => Some(error),
            Self::Engine(error) => Some(error),
            Self::Sources(error) => Some(&**error),
            Self::InvalidInput | Self::MissingSources(_) | Self::Panicked(_) => None,
        }
    }
}

/// The audio a project mix reads: decoded whole ([`DecodedAudioSources`]), or held in windows a
/// host fills as the mix reaches them.
pub trait ProjectAudioSources: AudioBlockProvider {
    /// Makes ready what `needs` reads, before the block that reads it renders. Audio decoded
    /// whole needs nothing.
    ///
    /// # Errors
    /// What decoding or holding the audio met.
    fn prepare(
        &mut self,
        _needs: &[alpha2_engine::AudioNeed],
        _cancel: &CancelToken,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        Ok(())
    }

    /// The most bytes of audio these have held at once, 0 when not counted.
    fn peak_bytes(&self) -> u64 {
        0
    }

    /// Sources that read the same audio on their own, for a second mix beside this one's; `None`
    /// when they cannot be read twice.
    fn fork(&self) -> Option<Self>
    where
        Self: Sized,
    {
        None
    }
}

impl ProjectAudioSources for DecodedAudioSources {}

/// What [`settle_project_audio`] replayed.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SettledAudio {
    /// Sources the replay read that had no media.
    pub missing_sources: Vec<SourceId>,
    /// How long the sources took to make its audio ready.
    pub decode: Duration,
    /// How long it took to mix.
    pub mix: Duration,
}

/// Resets `renderer` and replays the settling history before project sample `at` block by block,
/// so the sources never hold more than one step of it. A render at `at` then continues with the
/// samples it would mix after a replay of its own. `step` runs before every block.
///
/// # Errors
/// [`ProjectAudioError::Engine`], [`ProjectAudioError::Sources`], a cancel as
/// [`ProjectAudioError::Sink`], and whatever `step` returns.
pub fn settle_project_audio<E: From<ProjectAudioError>>(
    renderer: &mut AudioRenderer,
    snapshot: &EngineProject,
    sources: &mut dyn ProjectAudioSources,
    at: i64,
    cancel: &CancelToken,
    step: impl FnMut() -> Result<(), E>,
) -> Result<SettledAudio, E> {
    let settling = renderer
        .begin_settling(snapshot, at)
        .map_err(ProjectAudioError::Engine)?;
    finish_settling(settling, renderer, snapshot, sources, cancel, step)
}

/// Searches, in the same steps, the clips that `renderer` reads at project sample `at` and has not
/// searched, when it goes on there with an edited project ([`AudioRenderer::begin_searching`]).
///
/// # Errors
/// As [`settle_project_audio`].
pub fn search_project_audio(
    renderer: &mut AudioRenderer,
    snapshot: &EngineProject,
    sources: &mut dyn ProjectAudioSources,
    at: i64,
    cancel: &CancelToken,
) -> Result<SettledAudio, ProjectAudioError> {
    let settling = renderer
        .begin_searching(snapshot, at)
        .map_err(ProjectAudioError::Engine)?;
    finish_settling(settling, renderer, snapshot, sources, cancel, || Ok(()))
}

fn finish_settling<E: From<ProjectAudioError>>(
    mut settling: AudioSettling,
    renderer: &mut AudioRenderer,
    snapshot: &EngineProject,
    sources: &mut dyn ProjectAudioSources,
    cancel: &CancelToken,
    mut step: impl FnMut() -> Result<(), E>,
) -> Result<SettledAudio, E> {
    let mut settled = SettledAudio::default();
    while !settling.is_done() {
        step()?;
        if cancel.is_cancelled() {
            return Err(ProjectAudioError::Sink(EncodeError::Cancelled).into());
        }
        let needs = renderer
            .settling_needs(snapshot, &settling)
            .map_err(ProjectAudioError::Engine)?;
        let started = Instant::now();
        sources
            .prepare(&needs, cancel)
            .map_err(ProjectAudioError::Sources)?;
        let prepared = Instant::now();
        let missing = renderer
            .step_settling(snapshot, &mut settling, &*sources, TransportState::Playing)
            .map_err(ProjectAudioError::Engine)?;
        settled.decode += prepared - started;
        settled.mix += prepared.elapsed();
        for source in missing {
            if !settled.missing_sources.contains(&source) {
                settled.missing_sources.push(source);
            }
        }
    }
    Ok(settled)
}

/// One offline project-audio render request.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ProjectAudioRequest<'a> {
    /// Output channel count. One or two.
    pub channels: usize,
    /// Absolute project-rate sample index the range starts at, written as sample zero.
    pub start_sample: i64,
    /// Samples per channel to produce.
    pub total_frames: usize,
    /// Repeating block schedule, which may be irregular.
    pub block_sizes: &'a [usize],
    /// Tracks and buses to read beside the mix, for [`render_project_audio_with_taps`].
    pub taps: &'a [AudioTap],
}

/// Mixes a whole project audio range and writes exact project-rate blocks.
///
/// The offline counterpart of the browser pump: `sources` makes ready what each block reads and
/// the engine does gain, fades, panning, effects, bus summing and limiting. Irregular `block_sizes`
/// repeat, so callers can prove the mix is independent of block size.
///
/// # Errors
/// Returns [`ProjectAudioError::InvalidInput`] for an empty schedule or range,
/// [`ProjectAudioError::Engine`] when the renderer rejects the configuration,
/// [`ProjectAudioError::Sources`] when the sources cannot make a block's audio ready,
/// [`ProjectAudioError::MissingSources`] when an audible clip had no decoded media, and
/// [`ProjectAudioError::Sink`] when the destination rejects output.
pub fn render_project_audio(
    snapshot: &EngineProject,
    request: &ProjectAudioRequest<'_>,
    sources: &mut dyn ProjectAudioSources,
    sink: &mut dyn AudioBlockSink,
    cancel: &CancelToken,
) -> Result<(), ProjectAudioError> {
    render_project_audio_with_taps(snapshot, request, sources, sink, &mut [], cancel)
}

/// [`render_project_audio`], also writing each of `request.taps` into the sink at its position
/// in `tap_sinks`: the same blocks as the mix's, sample for sample in line with them. A tap is
/// read before the master, so it carries no master effects, gain or limiter.
///
/// # Errors
/// As [`render_project_audio`]; [`ProjectAudioError::InvalidInput`] also when `tap_sinks` are
/// not one per tap. Every sink is aborted when the render fails.
pub fn render_project_audio_with_taps(
    snapshot: &EngineProject,
    request: &ProjectAudioRequest<'_>,
    sources: &mut dyn ProjectAudioSources,
    sink: &mut dyn AudioBlockSink,
    tap_sinks: &mut [&mut dyn AudioBlockSink],
    cancel: &CancelToken,
) -> Result<(), ProjectAudioError> {
    let mut renderer = project_audio_renderer(snapshot, request, tap_sinks.len())?;
    write_project_audio(
        &mut renderer,
        snapshot,
        request,
        sources,
        (sink, tap_sinks),
        cancel,
    )
}

/// [`render_project_audio_with_taps`] normalized to `target` by a first pass that writes nothing.
///
/// The first pass reads `metering`, which it drops before the second reads `sources`, so what
/// `sources` decode is what the files hold. Taps are read before the master, so the gain does not
/// reach them. `measured` is the `step` of [`measure_loudness`].
///
/// # Errors
/// As [`render_project_audio_with_taps`]; the first pass meets a missing source before anything
/// is written. Every sink is aborted when the render fails.
pub fn render_project_audio_normalized(
    snapshot: &EngineProject,
    request: &ProjectAudioRequest<'_>,
    (target, mut metering): (LoudnessTarget, Box<dyn ProjectAudioSources + '_>),
    sources: &mut dyn ProjectAudioSources,
    (sink, tap_sinks): (&mut dyn AudioBlockSink, &mut [&mut dyn AudioBlockSink]),
    cancel: &CancelToken,
    measured: impl FnMut(usize) -> Result<(), ProjectAudioError>,
) -> Result<LoudnessOutcome, ProjectAudioError> {
    let mut renderer = project_audio_renderer(snapshot, request, tap_sinks.len())?;
    let window = ExportAudioWindow {
        start_sample: request.start_sample,
        frames: request.total_frames,
    };
    let outcome = match measure_loudness(
        &mut renderer,
        snapshot,
        window,
        target,
        &mut *metering,
        cancel,
        measured,
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            abort_all(sink, tap_sinks)?;
            return Err(error);
        }
    };
    drop(metering);
    write_project_audio(
        &mut renderer,
        snapshot,
        request,
        sources,
        (sink, tap_sinks),
        cancel,
    )?;
    Ok(LoudnessOutcome {
        output: renderer.output_loudness_report(),
        ..outcome
    })
}

/// The first pass of a normalized export: mixes `window` with `renderer` metering what reaches
/// its limiter, plans the gain that brings it to `target`, and leaves `renderer` reset with that
/// gain applied and metering its output. The outcome's `output` is `None`.
///
/// `step` gets the samples per channel measured so far, before the first block and after each.
///
/// # Errors
/// As [`settle_project_audio`], and [`ProjectAudioError::MissingSources`].
pub fn measure_loudness<E: From<ProjectAudioError>>(
    renderer: &mut AudioRenderer,
    snapshot: &EngineProject,
    window: ExportAudioWindow,
    target: LoudnessTarget,
    sources: &mut dyn ProjectAudioSources,
    cancel: &CancelToken,
    mut step: impl FnMut(usize) -> Result<(), E>,
) -> Result<LoudnessOutcome, E> {
    renderer
        .set_loudness_metering(true)
        .map_err(ProjectAudioError::Engine)?;
    let start = window.start_sample;
    let settled = settle_project_audio(renderer, snapshot, sources, start, cancel, || step(0))?;
    if !settled.missing_sources.is_empty() {
        return Err(ProjectAudioError::MissingSources(settled.missing_sources).into());
    }
    let mut done = 0;
    while done < window.frames {
        step(done)?;
        if cancel.is_cancelled() {
            return Err(ProjectAudioError::Sink(EncodeError::Cancelled).into());
        }
        let count = renderer.max_block().min(window.frames - done);
        let at = start.saturating_add(i64::try_from(done).unwrap_or(i64::MAX));
        let needs = renderer
            .audio_needs(snapshot, at, count)
            .map_err(ProjectAudioError::Engine)?;
        sources
            .prepare(&needs, cancel)
            .map_err(ProjectAudioError::Sources)?;
        let status = renderer
            .render(snapshot, at, count, &*sources, TransportState::Playing)
            .map_err(ProjectAudioError::Engine)?;
        if !status.missing_sources.is_empty() {
            return Err(ProjectAudioError::MissingSources(status.missing_sources).into());
        }
        done += count;
    }
    step(done)?;
    let measured = renderer
        .loudness_report()
        .ok_or(ProjectAudioError::InvalidInput)?;
    renderer
        .set_loudness_metering(false)
        .map_err(ProjectAudioError::Engine)?;
    renderer.reset();
    let limiter_threshold = renderer.limiter_threshold();
    let applied = alpha2_audio::LoudnessNormalization::plan(
        &measured,
        target.target_lufs,
        target.true_peak_ceiling_dbtp,
        limiter_threshold,
    );
    if let Some(plan) = applied {
        renderer
            .set_normalization_gain_db(plan.gain_db)
            .map_err(ProjectAudioError::Engine)?;
    }
    renderer
        .set_output_loudness_metering(true)
        .map_err(ProjectAudioError::Engine)?;
    Ok(LoudnessOutcome {
        target,
        limiter_threshold,
        measured,
        applied,
        output: None,
    })
}

fn settle(
    renderer: &mut AudioRenderer,
    snapshot: &EngineProject,
    at: i64,
    sources: &mut dyn ProjectAudioSources,
    cancel: &CancelToken,
) -> Result<Vec<SourceId>, ProjectAudioError> {
    settle_project_audio(renderer, snapshot, sources, at, cancel, || Ok(()))
        .map(|settled| settled.missing_sources)
}

fn project_audio_renderer(
    snapshot: &EngineProject,
    request: &ProjectAudioRequest<'_>,
    tap_sinks: usize,
) -> Result<AudioRenderer, ProjectAudioError> {
    let ProjectAudioRequest {
        channels,
        start_sample,
        total_frames,
        block_sizes,
        taps,
    } = *request;
    if total_frames == 0
        || block_sizes.is_empty()
        || block_sizes.contains(&0)
        || start_sample < 0
        || tap_sinks != taps.len()
    {
        return Err(ProjectAudioError::InvalidInput);
    }
    let max_block = block_sizes.iter().copied().max().unwrap_or(1);
    AudioRenderer::with_taps(snapshot, channels, max_block, taps).map_err(ProjectAudioError::Engine)
}

fn write_project_audio(
    renderer: &mut AudioRenderer,
    snapshot: &EngineProject,
    request: &ProjectAudioRequest<'_>,
    sources: &mut dyn ProjectAudioSources,
    (sink, tap_sinks): (&mut dyn AudioBlockSink, &mut [&mut dyn AudioBlockSink]),
    cancel: &CancelToken,
) -> Result<(), ProjectAudioError> {
    let ProjectAudioRequest {
        start_sample,
        total_frames,
        block_sizes,
        ..
    } = *request;
    let mut missing = match settle(renderer, snapshot, start_sample, sources, cancel) {
        Err(error @ ProjectAudioError::Sink(_)) => {
            abort_all(sink, tap_sinks)?;
            return Err(error);
        }
        settled => settled?,
    };
    let mut produced = 0;
    let mut sequence = 0;
    while produced < total_frames {
        if cancel.is_cancelled() {
            abort_all(sink, tap_sinks)?;
            return Err(ProjectAudioError::Sink(EncodeError::Cancelled));
        }
        let count = block_sizes[sequence % block_sizes.len()].min(total_frames - produced);
        let offset = i64::try_from(produced).unwrap_or(i64::MAX);
        let at = start_sample.saturating_add(offset);
        let needs = renderer
            .audio_needs(snapshot, at, count)
            .map_err(ProjectAudioError::Engine)?;
        sources
            .prepare(&needs, cancel)
            .map_err(ProjectAudioError::Sources)?;
        let status = renderer
            .render(snapshot, at, count, &*sources, TransportState::Playing)
            .map_err(ProjectAudioError::Engine)?;
        for source in &status.missing_sources {
            if !missing.contains(source) {
                missing.push(source.clone());
            }
        }
        let mut block = renderer.block(&status);
        block.start_sample = offset;
        sink.write_audio(&block, cancel)
            .map_err(ProjectAudioError::Sink)?;
        for (index, tap_sink) in tap_sinks.iter_mut().enumerate() {
            if let Some(mut block) = renderer.tap_block(index, &status) {
                block.start_sample = offset;
                tap_sink
                    .write_audio(&block, cancel)
                    .map_err(ProjectAudioError::Sink)?;
            }
        }
        produced += count;
        sequence += 1;
    }
    if !missing.is_empty() {
        abort_all(sink, tap_sinks)?;
        return Err(ProjectAudioError::MissingSources(missing));
    }
    sink.finish_audio(cancel).map_err(ProjectAudioError::Sink)?;
    for tap_sink in tap_sinks {
        tap_sink
            .finish_audio(cancel)
            .map_err(ProjectAudioError::Sink)?;
    }
    Ok(())
}

fn abort_all(
    sink: &mut dyn AudioBlockSink,
    tap_sinks: &mut [&mut dyn AudioBlockSink],
) -> Result<(), ProjectAudioError> {
    let mut aborted = sink.abort_audio();
    for tap_sink in tap_sinks {
        aborted = aborted.and(tap_sink.abort_audio());
    }
    aborted.map_err(ProjectAudioError::Sink)
}

#[cfg(test)]
#[path = "project_audio_tests.rs"]
pub(crate) mod tests;
