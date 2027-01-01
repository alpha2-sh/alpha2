//! Serves the `processPlugin` operation, streaming processor plugin outputs to derived WAV and
//! full-range matte MP4 files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use alpha2_engine::extract::{
    Delivery, Descriptor, ExtractorError, InputSpec, MaskFormat, Need, OutputSpec, PassInfo,
    SessionError, Step, Supplier,
};
use alpha2_engine::process::{
    MediaSink, OutputSummary, ProcessDriveError, ProcessEmitError, ProcessEmitter, ProcessRequest,
    ProcessSession, Processor, range_start_sample,
};
use alpha2_host_media::partial::{claimed_names, publish_together};
use alpha2_host_protocol::requests::ProcessPluginHostRequest;
use alpha2_media::{AudioBlock, AudioBlockSink, CancelToken, EncodeError, SpeakerLayout};
use alpha2_native::{
    ExistingOutput, MatteEncodeConfig, NativeMatteEncodeSink, NativeWavEncodeSink, OutputTarget,
    PartialOutput, SealedFileReport, SeekNeed,
};
use alpha2_time::{FrameRate, MediaTime};
use serde_json::{Value, json};

use crate::HostError;
use crate::PROTOCOL_VERSION;
use crate::error::HostPipelineError;
use crate::extract_request::{
    ExtractOptions, HostSupplier, TimelineAudio, TimelineFrames, extract_media_step, invalid_emit,
    load_plugin_with, request_refused,
};
use crate::host::{Host, SourceRead};
use crate::request_inputs::RequestInputs;
use crate::request_project::RequestProject;
use crate::serve_io::Responder;

const SILENCE_GAP_CHUNK_FRAMES: usize = 4096;

const fn existing_output(overwrite: bool) -> ExistingOutput {
    if overwrite {
        ExistingOutput::Replace
    } else {
        ExistingOutput::Refuse
    }
}

fn progress_message(request_id: &str, session: &ProcessSession) -> Value {
    let mut message = alpha2_engine::process::progress_json(session);
    message["protocolVersion"] = json!(PROTOCOL_VERSION);
    message["type"] = json!("progress");
    message["requestId"] = json!(request_id);
    message["phase"] = json!("process");
    message
}

fn encode_error(error: EncodeError) -> HostError {
    match error {
        EncodeError::Cancelled => HostError::new("CANCELLED", "the processor run was cancelled"),
        other => HostError::from(HostPipelineError::from_error(other)),
    }
}

fn claim_outputs(
    outputs: &BTreeMap<String, PathBuf>,
    existing: ExistingOutput,
) -> Result<BTreeMap<String, PartialOutput>, HostError> {
    outputs
        .iter()
        .map(|(name, path)| {
            let target = OutputTarget {
                path: path.clone(),
                existing,
            };
            PartialOutput::claim(&target, SeekNeed::Required)
                .map(|partial| (name.clone(), partial))
                .map_err(encode_error)
        })
        .collect()
}

fn session_finish_error(error: SessionError) -> HostError {
    match error {
        SessionError::EmptyOutput(_) => HostError::new("EXTRACTOR_FAILED", error.to_string()),
        other => HostError::new("INVALID_EMIT", other.to_string()),
    }
}

enum OutputSinkState {
    Audio {
        path: PathBuf,
        range_start: MediaTime,
        partial: Option<PartialOutput>,
        sink: Option<Box<NativeWavEncodeSink>>,
        sample_rate: Option<u32>,
        channels: Option<u32>,
    },
    VideoMatte {
        path: PathBuf,
        frame_rate: FrameRate,
        range_start: i64,
        partial: Option<PartialOutput>,
        sink: Option<Box<NativeMatteEncodeSink>>,
        width: Option<u32>,
        height: Option<u32>,
    },
}

enum SealedSink {
    Audio {
        path: PathBuf,
        sink: Box<NativeWavEncodeSink>,
        report: SealedFileReport,
        sample_rate: u32,
        channels: u32,
    },
    VideoMatte {
        path: PathBuf,
        sink: Box<NativeMatteEncodeSink>,
        report: SealedFileReport,
        width: u32,
        height: u32,
    },
}

impl SealedSink {
    fn abort(&mut self) {
        match self {
            Self::Audio { sink, .. } => {
                let _ = sink.abort_audio();
            }
            Self::VideoMatte { sink, .. } => {
                let _ = sink.abort();
            }
        }
    }

    const fn partial(&mut self) -> &mut PartialOutput {
        match self {
            Self::Audio { sink, .. } => sink.partial(),
            Self::VideoMatte { sink, .. } => sink.partial(),
        }
    }

    fn report(&self) -> Value {
        match self {
            Self::Audio {
                path,
                report,
                sample_rate,
                channels,
                ..
            } => {
                json!({
                    "kind": "audio",
                    "path": path.to_string_lossy(),
                    "sha256": report.sha256,
                    "bytes": report.bytes,
                    "sampleRate": *sample_rate,
                    "channels": *channels,
                    "frames": report.frames,
                })
            }
            Self::VideoMatte {
                path,
                sink,
                report,
                width,
                height,
            } => {
                json!({
                    "kind": "video_matte",
                    "path": path.to_string_lossy(),
                    "sha256": report.sha256,
                    "bytes": report.bytes,
                    "codec": sink.codec_name(),
                    "width": *width,
                    "height": *height,
                    "frames": report.frames,
                })
            }
        }
    }
}

struct SealedSinks<'a> {
    sealed: Vec<(String, SealedSink)>,
    cancel: &'a CancelToken,
}

impl SealedSinks<'_> {
    fn abort_all(&mut self) {
        for (_, sink) in &mut self.sealed {
            sink.abort();
        }
        self.sealed.clear();
    }

    fn publish_all(
        mut self,
        summaries: &BTreeMap<String, OutputSummary>,
    ) -> Result<serde_json::Map<String, Value>, HostError> {
        if self.cancel.is_cancelled() {
            self.abort_all();
            return Err(HostError::new(
                "CANCELLED",
                "the processor run was cancelled",
            ));
        }
        let mut outputs = self
            .sealed
            .iter_mut()
            .map(|(_, sink)| sink.partial())
            .collect::<Vec<_>>();
        publish_together(&mut outputs, self.cancel)
            .map_err(|stopped| encode_error(stopped.error).already_in_place(&stopped.in_place))?;
        let results = self
            .sealed
            .iter()
            .map(|(name, sink)| (name.clone(), sink.report()))
            .collect::<serde_json::Map<_, _>>();
        if results.len() != summaries.len() {
            return Err(HostError::new(
                "INTERNAL",
                "published outputs did not match session summary",
            ));
        }
        Ok(results)
    }
}

struct HostMediaSinks<'a> {
    outputs: BTreeMap<String, OutputSinkState>,
    cancel: &'a CancelToken,
    last_error: Option<HostError>,
}

impl<'a> HostMediaSinks<'a> {
    fn new(
        descriptor: &Descriptor,
        requested: &BTreeMap<String, PathBuf>,
        mut claimed: BTreeMap<String, PartialOutput>,
        frame_rate: FrameRate,
        range_start: MediaTime,
        cancel: &'a CancelToken,
    ) -> Result<Self, HostError> {
        let mut outputs = BTreeMap::new();
        for (name, path) in requested {
            let partial = claimed.remove(name);
            let spec = descriptor
                .outputs
                .iter()
                .find(|output| output.name() == name)
                .ok_or_else(|| {
                    HostError::new("INVALID_REQUEST", format!("undeclared output {name}"))
                })?;
            let state = match spec {
                OutputSpec::Audio { .. } => OutputSinkState::Audio {
                    path: path.clone(),
                    range_start,
                    partial,
                    sink: None,
                    sample_rate: None,
                    channels: None,
                },
                OutputSpec::VideoMatte { .. } => OutputSinkState::VideoMatte {
                    path: path.clone(),
                    frame_rate,
                    range_start: range_start.ticks(),
                    partial,
                    sink: None,
                    width: None,
                    height: None,
                },
                OutputSpec::Data(_) => {
                    return Err(HostError::new(
                        "INVALID_REQUEST",
                        format!("output {name} is not a derived media output"),
                    ));
                }
            };
            outputs.insert(name.clone(), state);
        }
        Ok(Self {
            outputs,
            cancel,
            last_error: None,
        })
    }

    fn take_error(&mut self, fallback: String) -> HostError {
        self.last_error
            .take()
            .unwrap_or_else(|| HostError::new("ENCODE_ERROR", fallback))
    }

    fn abort_all(&mut self) {
        for state in self.outputs.values_mut() {
            abort_state(state);
        }
    }

    fn seal_all(mut self) -> Result<SealedSinks<'a>, HostError> {
        let mut sealed = Vec::new();
        let outputs = std::mem::take(&mut self.outputs);
        let mut remaining = outputs.into_iter();
        while let Some((name, state)) = remaining.next() {
            let outcome = match state {
                OutputSinkState::Audio {
                    path,
                    sink: Some(mut sink),
                    sample_rate: Some(sample_rate),
                    channels: Some(channels),
                    ..
                } => sink
                    .seal_report(self.cancel)
                    .map_err(encode_error)
                    .map(|report| {
                        Some(SealedSink::Audio {
                            path,
                            sink,
                            report,
                            sample_rate,
                            channels,
                        })
                    }),
                OutputSinkState::VideoMatte {
                    path,
                    sink: Some(mut sink),
                    width: Some(width),
                    height: Some(height),
                    ..
                } => sink
                    .seal_report(self.cancel)
                    .map_err(encode_error)
                    .map(|report| {
                        Some(SealedSink::VideoMatte {
                            path,
                            sink,
                            report,
                            width,
                            height,
                        })
                    }),
                OutputSinkState::Audio { .. } | OutputSinkState::VideoMatte { .. } => Ok(None),
            };
            match outcome {
                Ok(Some(entry)) => sealed.push((name, entry)),
                Ok(None) => {}
                Err(error) => {
                    for (_, mut entry) in sealed {
                        entry.abort();
                    }
                    for (_, mut leftover) in remaining {
                        abort_state(&mut leftover);
                    }
                    return Err(error);
                }
            }
        }
        Ok(SealedSinks {
            sealed,
            cancel: self.cancel,
        })
    }
}

fn unclaimed_output(path: &Path) -> HostError {
    HostError::new(
        "INTERNAL",
        format!("the output {} was not claimed", path.display()),
    )
}

fn abort_state(state: &mut OutputSinkState) {
    match state {
        OutputSinkState::Audio { sink, .. } => {
            if let Some(mut sink) = sink.take() {
                let _ = sink.abort_audio();
            }
        }
        OutputSinkState::VideoMatte { sink, .. } => {
            if let Some(mut sink) = sink.take() {
                let _ = sink.abort();
            }
        }
    }
}

impl MediaSink for HostMediaSinks<'_> {
    fn audio_block(
        &mut self,
        output: &str,
        start_sample: i64,
        frames: u32,
        rate: u32,
        speakers: &SpeakerLayout,
        samples: &[f32],
    ) -> Result<(), String> {
        let Self {
            outputs,
            cancel,
            last_error,
        } = self;
        let mut stash = |error: HostError| {
            let message = error.message.clone();
            *last_error = Some(error);
            message
        };
        let Some(OutputSinkState::Audio {
            path,
            range_start,
            partial,
            sink,
            sample_rate,
            channels: stored_channels,
        }) = outputs.get_mut(output)
        else {
            return Err(format!("unknown audio output {output}"));
        };
        let speakers = *speakers;
        let channel_count = speakers.channels();
        let wav_sink = if let Some(existing_sink) = sink {
            existing_sink
        } else {
            let partial = partial
                .take()
                .ok_or_else(|| stash(unclaimed_output(path)))?;
            let created = NativeWavEncodeSink::create_derived(partial, rate, speakers)
                .map_err(|error| stash(encode_error(error)))?;
            *sample_rate = Some(rate);
            *stored_channels = u32::try_from(channel_count).ok();
            sink.insert(Box::new(created))
        };
        let origin = range_start_sample(*range_start, rate);
        let target_offset = u64::try_from(start_sample.saturating_sub(origin)).unwrap_or(0);
        while wav_sink.frames_written() < target_offset {
            let written = wav_sink.frames_written();
            let gap = usize::try_from(target_offset - written)
                .unwrap_or(SILENCE_GAP_CHUNK_FRAMES)
                .min(SILENCE_GAP_CHUNK_FRAMES);
            let silence = AudioBlock {
                start_sample: i64::try_from(written).unwrap_or(i64::MAX),
                sample_rate: rate,
                speakers,
                channels: vec![vec![0.0_f32; gap]; channel_count],
            };
            wav_sink
                .write_audio(&silence, cancel)
                .map_err(|error| stash(encode_error(error)))?;
        }
        let frame_count = frames as usize;
        let mut planes = Vec::with_capacity(channel_count);
        for ch in 0..channel_count {
            let offset = ch * frame_count;
            planes.push(samples[offset..offset + frame_count].to_vec());
        }
        let block = AudioBlock {
            start_sample: i64::try_from(wav_sink.frames_written()).unwrap_or(i64::MAX),
            sample_rate: rate,
            speakers,
            channels: planes,
        };
        wav_sink
            .write_audio(&block, cancel)
            .map_err(|error| stash(encode_error(error)))
    }

    fn mask_frame(
        &mut self,
        output: &str,
        time: MediaTime,
        width: u32,
        height: u32,
        _format: MaskFormat,
        data: &[u8],
    ) -> Result<(), String> {
        let Self {
            outputs,
            cancel,
            last_error,
        } = self;
        let mut stash = |error: HostError| {
            let message = error.message.clone();
            *last_error = Some(error);
            message
        };
        let Some(OutputSinkState::VideoMatte {
            path,
            frame_rate,
            range_start,
            partial,
            sink,
            width: stored_width,
            height: stored_height,
        }) = outputs.get_mut(output)
        else {
            return Err(format!("unknown video_matte output {output}"));
        };
        let matte_sink = if let Some(existing) = sink {
            existing
        } else {
            let partial = partial
                .take()
                .ok_or_else(|| stash(unclaimed_output(path)))?;
            let created = NativeMatteEncodeSink::create_claimed(
                partial,
                MatteEncodeConfig {
                    width,
                    height,
                    frame_rate: *frame_rate,
                },
            )
            .map_err(|error| stash(encode_error(error)))?;
            *stored_width = Some(width);
            *stored_height = Some(height);
            sink.insert(Box::new(created))
        };
        let pts = MediaTime(time.ticks().saturating_sub(*range_start).max(0));
        matte_sink
            .write_luma8(pts, data, cancel)
            .map_err(|error| stash(encode_error(error)))
    }
}

/// Answers a `processPlugin` request by running a processor plugin and writing its derived outputs.
///
/// # Errors
/// Returns a [`HostError`] if validation, plugin loading, decoding, processing, or encoding fails.
pub fn handle(
    host: &mut Host,
    request: ProcessPluginHostRequest,
    out: &Responder,
    options: ExtractOptions,
) -> Result<Value, HostError> {
    let assets = request.assets.clone();
    process(host, request, out, options)
        .map_err(|error| crate::remote_media::name_source(error, &assets))
}

#[expect(
    clippy::too_many_lines,
    reason = "validates request, prepares media readers, runs session, and executes three-stage publish"
)]
fn process(
    host: &mut Host,
    request: ProcessPluginHostRequest,
    out: &Responder,
    options: ExtractOptions,
) -> Result<Value, HostError> {
    let started = Instant::now();
    request.check()?;
    let ProcessPluginHostRequest {
        request_id,
        project,
        assets,
        proxies,
        frames,
        resources,
        media,
        effect_assets,
        font_files,
        effects,
        plugin,
        input,
        params,
        outputs,
        overwrite,
        remote_content_hash,
        ..
    } = request;

    let inputs = RequestInputs {
        assets: &assets,
        proxies: &proxies,
        frames: &frames,
        resources: &resources,
        effect_assets: &effect_assets,
        font_files: &font_files,
        remote_content_hash,
    };
    let supplied_inputs: Vec<(String, &Path)> = plugin
        .supplied
        .iter()
        .map(|(slot, path)| (format!("the supplied resource {slot:?}"), path.as_path()))
        .collect();
    let claims = outputs
        .values()
        .map(|path| claimed_names(path))
        .collect::<Vec<_>>();
    inputs.refuse_outputs(&claims, &supplied_inputs)?;
    let claimed = claim_outputs(&outputs, existing_output(overwrite))?;

    let cancel = crate::termination::export_cancel();
    let mut loaded = load_plugin_with(
        host,
        &plugin,
        &params,
        options,
        &cancel,
        alpha2_host_plugins::load_processor,
    )?;
    let descriptor = loaded.describe().clone();
    let project = RequestProject::read(project.text())?;
    let parsed = project.document();
    let process_request = ProcessRequest {
        processor: descriptor.id.clone(),
        version: descriptor.version,
        params: params.clone(),
        input: input.clone(),
        outputs: outputs.keys().cloned().collect(),
    };
    let session = ProcessSession::new(parsed, &descriptor, process_request)
        .map_err(|error| request_refused(&error, "processPlugin"))?;
    let (paths, original) = host.extract_media(
        &project,
        &assets,
        &proxies,
        &frames,
        &resources,
        &effect_assets,
        &font_files,
        media,
        input.source_id.as_ref().map(|source| SourceRead {
            source,
            stream: input.stream,
        }),
        remote_content_hash,
    )?;
    let renderer = alpha2_render::CpuRenderer::new(crate::config::configured_render_threads());
    let source = input.source_id.clone();
    let path = |id: &alpha2_media::SourceId| paths.get(id.as_str()).cloned();
    let video = match (&source, &descriptor.input) {
        (Some(id), InputSpec::Video { .. }) => {
            let path = path(id).ok_or_else(|| {
                HostError::new("MISSING_INPUT", format!("no media for source {id}"))
            })?;
            Some(crate::extract_request::source_video_reader(
                parsed, id, &path, &input, &cancel,
            )?)
        }
        _ => None,
    };
    let audio = match (&source, session.context().audio) {
        (Some(id), Some((rate, _, _))) => {
            let path = path(id).ok_or_else(|| {
                HostError::new("MISSING_INPUT", format!("no media for source {id}"))
            })?;
            let decoder = alpha2_native::NativeAudioDecoder::open_stream(&path, rate, input.stream)
                .map_err(|error| HostError::from(HostPipelineError::from_error(error)))?;
            Some(alpha2_host_pipeline::extract::AudioReader::new(
                decoder,
                id.clone(),
                rate,
                (*cancel).clone(),
            ))
        }
        _ => None,
    };
    let timeline_audio = match (&source, session.context().audio) {
        (None, Some((rate, _, _))) => {
            let sources = crate::audio::windowed_audio_sources(
                parsed,
                &paths,
                parsed.settings.sample_rate,
                host.memory.audio_window.byte_budget(),
                host.failure.decoding(),
            )
            .map_err(HostError::from)?;
            Some(
                TimelineAudio::new(
                    project.snapshot()?.clone(),
                    input.audio_tap().as_ref(),
                    rate,
                    sources,
                    (*cancel).clone(),
                )
                .map_err(|error| HostError::from(HostPipelineError::from(error)))?,
            )
        }
        _ => None,
    };
    let frame_rate = session
        .context()
        .frame_rate
        .unwrap_or(parsed.settings.frame_rate);
    let timeline = source.is_none().then(|| TimelineFrames {
        host: &mut *host,
        project,
        assets: &paths,
        effect_assets: &effect_assets,
        effects,
        range: input.range,
        rate: frame_rate,
        session: None,
    });
    let mut supplier = HostSupplier {
        reader: alpha2_host_pipeline::extract::ReaderSupplier::new(&renderer, video, audio),
        timeline,
        timeline_audio,
        last_error: None,
    };
    let mut sinks = HostMediaSinks::new(
        &descriptor,
        &outputs,
        claimed,
        frame_rate,
        input.range.start(),
        &cancel,
    )?;
    let mut session = match run_processor(
        session,
        &mut supplier,
        (!loaded.calls_are_bounded(), &mut loaded),
        &mut sinks,
        out,
        &request_id,
        &cancel,
    )
    .and_then(|session| supplier.finish().map(|()| session))
    {
        Ok(session) => session,
        Err(error) => {
            sinks.abort_all();
            return Err(error);
        }
    };
    let mut sealed = match sinks.seal_all() {
        Ok(sealed) => sealed,
        Err(error) => {
            loaded.discard();
            return Err(error);
        }
    };
    let summaries = match session.finish() {
        Ok(summaries) => summaries,
        Err(error) => {
            loaded.discard();
            sealed.abort_all();
            return Err(session_finish_error(error));
        }
    };
    let output_entries = sealed.publish_all(&summaries)?;
    let plugin_made_by = loaded.made_by();
    let made_by = json!({
        "processor": descriptor.id,
        "version": descriptor.version,
        "params": params,
        "input": input,
        "input_fingerprint": original,
        "plugin": plugin_made_by,
    });
    let total = started.elapsed();
    Ok(json!({
        "outputs": output_entries,
        "madeBy": made_by,
        "timings": {
            "totalMs": total.as_secs_f64() * 1_000.0,
        },
    }))
}

fn too_large(error: &SessionError) -> HostError {
    HostError::new("RESOURCE_LIMIT", error.to_string())
}

fn emit_into(
    session: &mut ProcessSession,
    emits: &[alpha2_engine::process::ProcessEmit],
    sinks: &mut HostMediaSinks<'_>,
) -> Result<(), HostError> {
    session.emit(emits, sinks).map_err(|error| match error {
        ProcessEmitError::Session(error @ SessionError::OutputTooLarge { .. }) => too_large(&error),
        ProcessEmitError::Session(SessionError::InvalidEmit { index, reason }) => {
            invalid_emit(index, &reason)
        }
        ProcessEmitError::Session(other) => HostError::new("INVALID_EMIT", other.to_string()),
        ProcessEmitError::Sink(message) => sinks.take_error(message),
    })
}

fn run_processor(
    mut session: ProcessSession,
    supplier: &mut HostSupplier<'_>,
    (unbounded, processor): (bool, &mut dyn Processor),
    sinks: &mut HostMediaSinks<'_>,
    out: &Responder,
    request_id: &str,
    cancel: &CancelToken,
) -> Result<ProcessSession, HostError> {
    let call = || {
        if unbounded {
            crate::heartbeat::request_step(crate::heartbeat::RequestSide::Plugin, "plugin call");
            None
        } else {
            crate::heartbeat::request_idle()
        }
    };
    let failed = |error: ExtractorError| {
        let mut failure = match error.code {
            Some(code) => HostError::new(code, error.message),
            None => HostError::new(
                "EXTRACTOR_FAILED",
                format!("the processor failed: {}", error.message),
            ),
        };
        failure.details = error.details.map(Value::Object);
        failure
    };
    let internal = |error: SessionError| HostError::new("INTERNAL", error.to_string());
    out.send(&progress_message(request_id, &session))?;
    let called = call();
    processor.begin(&session.context()).map_err(failed)?;
    drop(called);
    loop {
        if cancel.is_cancelled() {
            return Err(HostError::new(
                "CANCELLED",
                "the processor run was cancelled",
            ));
        }
        match session.next() {
            Step::Need(need) => match &need {
                Need::SourceFrame { .. } | Need::TimelineFrame { .. } => {
                    extract_media_step();
                    alpha2_engine::process::supply_frame(&mut session, &need, processor, supplier)
                        .map_err(|error| match error {
                            ProcessDriveError::Supplier(message) => {
                                supplier.take_host_error(message)
                            }
                            ProcessDriveError::Session(error) => internal(error),
                            other => HostError::new("INTERNAL", other.to_string()),
                        })?;
                }
                Need::SourceAudio { .. } | Need::TimelineAudio { .. } => {
                    extract_media_step();
                    let block = supplier
                        .audio(&need)
                        .map_err(|message| supplier.take_host_error(message))?;
                    session.supply_audio(block).map_err(|error| match error {
                        SessionError::OutputTooLarge { .. } => too_large(&error),
                        other => internal(other),
                    })?;
                }
            },
            Step::PassBoundary { pass, direction } => {
                out.send(&progress_message(request_id, &session))?;
                let called = call();
                processor
                    .pass(&PassInfo { pass, direction })
                    .map_err(failed)?;
                drop(called);
            }
            Step::Deliver(delivery) => {
                let mut emitter = ProcessEmitter::default();
                let called = call();
                match &delivery {
                    Delivery::Video(frame) => processor.video(frame, &mut emitter),
                    Delivery::Audio(block) => processor.audio(block, &mut emitter),
                }
                .map_err(failed)?;
                drop(called);
                if let Err(error) = emit_into(&mut session, emitter.emits(), sinks) {
                    processor.discard();
                    return Err(error);
                }
                out.send(&progress_message(request_id, &session))?;
            }
            Step::Done => break,
        }
    }
    out.send(&progress_message(request_id, &session))?;
    let mut emitter = ProcessEmitter::default();
    let called = call();
    processor.end(&mut emitter).map_err(failed)?;
    drop(called);
    if let Err(error) = emit_into(&mut session, emitter.emits(), sinks) {
        processor.discard();
        return Err(error);
    }
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alpha2_media::{DecodeEvent, Decoder};
    use alpha2_native::NativeAudioDecoder;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn scratch_dir(name: &str) -> alpha2_test_support::ScratchDir {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        alpha2_test_support::scratch_dir(&format!("process-req-{name}-{id}"))
    }

    fn two_audio_descriptor() -> Descriptor {
        serde_json::from_value(json!({
            "id": "com.example.stems",
            "version": 1,
            "input": {
                "media": "audio",
                "from": ["timeline"],
                "format": "f32",
                "sample_rate": 48_000,
                "channels": "source",
                "block_frames": 480
            },
            "outputs": [
                {
                    "name": "a",
                    "kind": "audio",
                    "format": "f32",
                    "sample_rate": 48_000,
                    "channels": "source"
                },
                {
                    "name": "b",
                    "kind": "audio",
                    "format": "f32",
                    "sample_rate": 48_000,
                    "channels": "source"
                }
            ]
        }))
        .expect("descriptor")
    }

    fn partial_files(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .expect("read_dir")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                name != "a.wav" && name != "b.wav"
            })
            .collect()
    }

    #[test]
    fn second_sink_seal_failure_leaves_neither_file_and_keeps_existing_first() {
        let dir = scratch_dir("seal-fail");
        let first = dir.join("a.wav");
        let second = dir.join("b.wav");
        std::fs::write(&first, b"keep-first").expect("pre-existing first");
        let cancel = CancelToken::default();
        let outputs = BTreeMap::from([
            ("a".to_owned(), first.clone()),
            ("b".to_owned(), second.clone()),
        ]);
        let mut sinks = HostMediaSinks::new(
            &two_audio_descriptor(),
            &outputs,
            claim_outputs(&outputs, ExistingOutput::Replace).expect("claimed"),
            FrameRate::new(30, 1).expect("fps"),
            MediaTime(0),
            &cancel,
        )
        .expect("sinks");

        assert_eq!(partial_files(&dir).len(), 2, "both outputs are claimed");
        sinks
            .audio_block("a", 0, 16, 48_000, &SpeakerLayout::MONO, &[0.25; 16])
            .expect("write a");
        sinks
            .audio_block("b", 0, 16, 48_000, &SpeakerLayout::MONO, &[0.5; 16])
            .expect("write b");

        let b_partial =
            alpha2_host_media::partial::partial_output_path(&second).expect("partial path");
        std::fs::remove_file(&b_partial).expect("remove b partial to force hash error");

        let err = sinks
            .seal_all()
            .err()
            .expect("second sink failing during seal must fail");
        assert_ne!(err.code, "CANCELLED");
        assert_eq!(std::fs::read(&first).expect("first"), b"keep-first");
        assert!(!second.exists());
        assert_eq!(partial_files(&dir).len(), 0);
    }

    #[test]
    fn cancel_before_publish_leaves_neither_file_and_keeps_existing_first() {
        let dir = scratch_dir("cancel-between");
        let first = dir.join("a.wav");
        let second = dir.join("b.wav");
        std::fs::write(&first, b"keep-first").expect("pre-existing first");
        let cancel = CancelToken::default();
        let outputs = BTreeMap::from([
            ("a".to_owned(), first.clone()),
            ("b".to_owned(), second.clone()),
        ]);
        let mut sinks = HostMediaSinks::new(
            &two_audio_descriptor(),
            &outputs,
            claim_outputs(&outputs, ExistingOutput::Replace).expect("claimed"),
            FrameRate::new(30, 1).expect("fps"),
            MediaTime(0),
            &cancel,
        )
        .expect("sinks");

        sinks
            .audio_block("a", 0, 16, 48_000, &SpeakerLayout::MONO, &[0.25; 16])
            .expect("write a");
        sinks
            .audio_block("b", 0, 16, 48_000, &SpeakerLayout::MONO, &[0.5; 16])
            .expect("write b");

        let sealed = sinks.seal_all().expect("seal both");
        assert_eq!(std::fs::read(&first).expect("first"), b"keep-first");
        assert!(!second.exists());

        cancel.cancel();
        let summaries = BTreeMap::from([
            (
                "a".to_owned(),
                OutputSummary::Audio {
                    sample_rate: 48_000,
                    channels: 1,
                    frames: 16,
                    range_start_sample: 0,
                },
            ),
            (
                "b".to_owned(),
                OutputSummary::Audio {
                    sample_rate: 48_000,
                    channels: 1,
                    frames: 16,
                    range_start_sample: 0,
                },
            ),
        ]);
        let err = sealed
            .publish_all(&summaries)
            .expect_err("cancel before publish must fail");
        assert_eq!(err.code, "CANCELLED");
        assert_eq!(std::fs::read(&first).expect("first"), b"keep-first");
        assert!(!second.exists());
        assert_eq!(partial_files(&dir).len(), 0);
    }

    #[test]
    fn a_cancel_or_a_failed_move_leaves_every_older_output_or_replaces_all() {
        let dir = scratch_dir("together");
        let paths = ["a", "b"].map(|name| dir.join(format!("{name}.wav")));
        for (step, at, replaced) in [
            (Some("sync"), 1, false),
            (Some("sync"), 2, false),
            (Some("rename"), 1, true),
            (None, 0, false),
        ] {
            let first_blocked = step.is_none();
            for path in &paths {
                std::fs::write(path, b"earlier").expect("an older file");
            }
            let cancel = CancelToken::default();
            let outputs = ["a", "b"]
                .map(String::from)
                .into_iter()
                .zip(paths.clone())
                .collect();
            let mut sinks = HostMediaSinks::new(
                &two_audio_descriptor(),
                &outputs,
                claim_outputs(&outputs, ExistingOutput::Replace).expect("claimed"),
                FrameRate::new(30, 1).expect("fps"),
                MediaTime(0),
                &cancel,
            )
            .expect("sinks");
            let mut summaries = BTreeMap::new();
            for name in ["a", "b"] {
                sinks
                    .audio_block(name, 0, 16, 48_000, &SpeakerLayout::MONO, &[0.25; 16])
                    .expect("a block");
                let summary = OutputSummary::Audio {
                    sample_rate: 48_000,
                    channels: 1,
                    frames: 16,
                    range_start_sample: 0,
                };
                summaries.insert(name.to_owned(), summary);
            }
            let sealed = sinks.seal_all().expect("sealed");
            if first_blocked {
                std::fs::remove_file(&paths[0]).expect("the older file");
                std::fs::create_dir(&paths[0]).expect("a folder in the way");
            }
            let (token, reached) = (cancel.clone(), std::cell::Cell::new(0));
            alpha2_host_media::partial::hooks::ON_EVENT.set(Some(Box::new(move |event| {
                if Some(event) == step {
                    reached.set(reached.get() + 1);
                    if reached.get() == at {
                        token.cancel();
                    }
                }
            })));
            let published = sealed.publish_all(&summaries);
            alpha2_host_media::partial::hooks::ON_EVENT.set(None);
            assert_eq!(cancel.is_cancelled(), !first_blocked, "{step:?} {at}");
            assert_eq!(published.is_ok(), replaced, "{step:?} {at}: {published:?}");
            if let Err(error) = published {
                assert_eq!(error.code == "CANCELLED", !first_blocked, "{error:?}");
                assert!(error.outputs_in_place().is_empty(), "{error:?}");
            }
            for path in &paths[usize::from(first_blocked)..] {
                let bytes = std::fs::read(path).expect("an output");
                assert_eq!(bytes != b"earlier", replaced, "{step:?} {at}");
            }
            let partials = partial_files(&dir)
                .into_iter()
                .filter(|path| path.to_string_lossy().contains("a2partial"))
                .collect::<Vec<_>>();
            assert!(partials.is_empty(), "{step:?} {at}: {partials:?}");
        }
    }

    #[test]
    fn rename_failure_reports_outputs_already_in_place() {
        let dir = scratch_dir("rename-fail");
        let first = dir.join("a.wav");
        let second = dir.join("b.wav");
        let cancel = CancelToken::default();
        let outputs = BTreeMap::from([
            ("a".to_owned(), first.clone()),
            ("b".to_owned(), second.clone()),
        ]);
        let mut sinks = HostMediaSinks::new(
            &two_audio_descriptor(),
            &outputs,
            claim_outputs(&outputs, ExistingOutput::Replace).expect("claimed"),
            FrameRate::new(30, 1).expect("fps"),
            MediaTime(0),
            &cancel,
        )
        .expect("sinks");

        sinks
            .audio_block("a", 0, 16, 48_000, &SpeakerLayout::MONO, &[0.25; 16])
            .expect("write a");
        sinks
            .audio_block("b", 0, 16, 48_000, &SpeakerLayout::MONO, &[0.5; 16])
            .expect("write b");

        let sealed = sinks.seal_all().expect("seal both");
        std::fs::create_dir(&second).expect("block second destination with directory");
        let summaries = BTreeMap::from([
            (
                "a".to_owned(),
                OutputSummary::Audio {
                    sample_rate: 48_000,
                    channels: 1,
                    frames: 16,
                    range_start_sample: 0,
                },
            ),
            (
                "b".to_owned(),
                OutputSummary::Audio {
                    sample_rate: 48_000,
                    channels: 1,
                    frames: 16,
                    range_start_sample: 0,
                },
            ),
        ]);
        let err = sealed
            .publish_all(&summaries)
            .expect_err("second publish over directory must fail");
        assert!(
            err.message.contains("already in place")
                && err.message.contains(&first.display().to_string()),
            "{}",
            err.message
        );
        assert!(first.exists());
        assert!(
            partial_files(&dir).iter().all(|path| {
                !path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.contains("a2partial"))
            }),
            "no .a2partial file should remain: {:?}",
            partial_files(&dir)
        );
    }

    #[test]
    fn audio_block_offset_by_480_samples_pads_480_leading_zeros() {
        let dir = scratch_dir("wav-origin");
        let out_wav = dir.join("padded.wav");
        let cancel = CancelToken::default();
        let outputs = BTreeMap::from([("a".to_owned(), out_wav.clone())]);
        let range_start = MediaTime(120_000);
        let origin = range_start_sample(range_start, 48_000);
        assert_eq!(origin, 48_000);
        let mut sinks = HostMediaSinks::new(
            &two_audio_descriptor(),
            &outputs,
            claim_outputs(&outputs, ExistingOutput::Refuse).expect("claimed"),
            FrameRate::new(30, 1).expect("fps"),
            range_start,
            &cancel,
        )
        .expect("sinks");

        sinks
            .audio_block(
                "a",
                origin + 480,
                64,
                48_000,
                &SpeakerLayout::MONO,
                &[0.5; 64],
            )
            .expect("write block");
        let sealed = sinks.seal_all().expect("seal");
        let summaries = BTreeMap::from([(
            "a".to_owned(),
            OutputSummary::Audio {
                sample_rate: 48_000,
                channels: 1,
                frames: 64,
                range_start_sample: origin,
            },
        )]);
        let entries = sealed.publish_all(&summaries).expect("publish");
        assert_eq!(entries["a"]["frames"], json!(544));

        let mut decoder = NativeAudioDecoder::open(&out_wav, 48_000).expect("open wav");
        let mut samples = Vec::new();
        loop {
            match decoder.decode_next(&cancel).expect("decode") {
                DecodeEvent::Audio(block) => samples.extend_from_slice(&block.channels[0]),
                DecodeEvent::EndOfStream => break,
                DecodeEvent::Video(_) | DecodeEvent::Retry => {}
            }
        }
        assert_eq!(samples.len(), 544);
        assert!(samples[..480].iter().all(|&s| s == 0.0));
        assert!(samples[480..].iter().all(|&s| (s - 0.5).abs() < 1e-6));
    }

    #[cfg(unix)]
    #[test]
    fn a_cancel_answers_cancelled_when_the_partial_output_cannot_be_removed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch_dir("cancel-discard");
        let cancel = CancelToken::default();
        let outputs = BTreeMap::from([("a".to_owned(), dir.join("a.wav"))]);
        let mut sinks = HostMediaSinks::new(
            &two_audio_descriptor(),
            &outputs,
            claim_outputs(&outputs, ExistingOutput::Replace).expect("claimed"),
            FrameRate::new(30, 1).expect("fps"),
            MediaTime(0),
            &cancel,
        )
        .expect("sinks");
        sinks
            .audio_block("a", 0, 16, 48_000, &SpeakerLayout::MONO, &[0.25; 16])
            .expect("write a");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).expect("read only");
        cancel.cancel();
        let written = sinks.audio_block("a", 16, 16, 48_000, &SpeakerLayout::MONO, &[0.25; 16]);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("restore");
        let error = written
            .map_err(|message| sinks.take_error(message))
            .expect_err("cancelled write");
        drop(sinks);
        assert_eq!(error.code, "CANCELLED", "{error:?}");
    }
}
