//! An export without video and the stems of any export, written with no renderer or GPU device.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use alpha2_audio::TransportState;
use alpha2_engine::{AudioRenderer, AudioTap, EngineProject};
use alpha2_host_media::partial::claimed_names;
use alpha2_host_media::remote::SourceLocation;
use alpha2_host_protocol::requests::{AudioFileFormat, StemRequest};
use alpha2_media::{
    AudioBlockSink as _, CancelToken, Container, EncodeError, ExportAudioCodec, SpeakerLayout,
};
use alpha2_model::Project;
use alpha2_native::{
    AudioFileCodec, AudioFileConfig, ExistingOutput, NativeAudioCodec, NativeAudioFileSink,
    NativeWavEncodeSink, OutputTarget,
};
use alpha2_time::{FrameRate, MediaTime, TimeRange};
use serde_json::{Value, json};

use crate::config::{ResolvedAudioRate, VideoDecodePolicy};
use crate::error::HostPipelineError;
use crate::failure::{ExportPhase, FailureContext};
use crate::heartbeat::{RequestSide, request_step};
use crate::protocol::{AudioQualityRequest, ExportRequest, HostError, LoudnessRequest, Progress};
use crate::request_project::RequestProject;

const AUDIO_BLOCK_FRAMES: usize = 4_096;

const PROGRESS_INTERVAL_FRAMES: usize = 48_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AudioFileEncoding {
    format: AudioFileFormat,
    rate: Option<ResolvedAudioRate>,
}

impl AudioFileEncoding {
    pub(crate) fn resolve(format: AudioFileFormat, quality: AudioQualityRequest) -> Self {
        Self {
            format,
            rate: format
                .codec
                .encoded()
                .map(|codec| ResolvedAudioRate::resolve(quality, codec)),
        }
    }

    fn codec(&self) -> Result<AudioFileCodec, HostPipelineError> {
        match (
            self.format.codec.pcm(),
            self.format.codec.encoded(),
            self.rate,
        ) {
            (Some(samples), _, _) => Ok(AudioFileCodec::Pcm(samples)),
            (None, Some(codec), Some(rate)) => Ok(AudioFileCodec::Encoded {
                codec: NativeAudioCodec::from_model(codec),
                bit_rate: rate.bitrate,
            }),
            _ => Err(HostPipelineError::new(format!(
                "audio codec {} resolved without a rate",
                self.format.codec
            ))),
        }
    }

    fn require_encoder(&self) -> Result<(), HostPipelineError> {
        let Some(codec) = self.format.codec.encoded() else {
            return Ok(());
        };
        let codec = NativeAudioCodec::from_model(codec);
        if alpha2_native::audio_encoder_capabilities()
            .iter()
            .any(|capability| capability.codec == codec)
        {
            return Ok(());
        }
        Err(HostPipelineError::coded(
            "INVALID_INPUT",
            format!("this FFmpeg runtime has no {} encoder", codec.as_str()),
        ))
    }

    fn require_room(
        &self,
        field: &str,
        sample_rate: u32,
        frames: usize,
    ) -> Result<(), HostPipelineError> {
        let (Container::Wav, Some(samples)) = (self.format.container, self.format.codec.pcm())
        else {
            return Ok(());
        };
        let frames = u64::try_from(frames).unwrap_or(u64::MAX);
        NativeWavEncodeSink::check_length(sample_rate, &SpeakerLayout::STEREO, samples, frames)
            .map_err(|error| {
                let reason = match error {
                    EncodeError::Adapter(reason) => reason,
                    other => other.to_string(),
                };
                HostPipelineError::coded("INVALID_INPUT", format!("{field}: {reason}"))
            })
    }

    fn open(
        &self,
        output: &OutputTarget,
        sample_rate: u32,
    ) -> Result<NativeAudioFileSink, HostPipelineError> {
        request_step(RequestSide::Output, "audio encoder open");
        NativeAudioFileSink::create(
            output.clone(),
            AudioFileConfig {
                container: self.format.container,
                codec: self.codec()?,
                sample_rate,
                speakers: SpeakerLayout::STEREO,
            },
        )
        .map_err(HostPipelineError::from_error)
    }

    const fn container(&self) -> Container {
        self.format.container
    }

    const fn audio_codec(&self) -> ExportAudioCodec {
        self.format.codec
    }

    fn rate_json(&self) -> Value {
        self.rate.map_or(Value::Null, ResolvedAudioRate::to_json)
    }
}

struct AudioFile {
    output: PathBuf,
    encoding: AudioFileEncoding,
    sink: NativeAudioFileSink,
    encoder: Option<String>,
    publish: Option<alpha2_native::PublishReport>,
}

impl AudioFile {
    fn open(
        output: &OutputTarget,
        encoding: AudioFileEncoding,
        sample_rate: u32,
    ) -> Result<Self, HostPipelineError> {
        let sink = encoding.open(output, sample_rate)?;
        Ok(Self {
            output: output.path.clone(),
            encoding,
            encoder: sink.encoder_name().map(str::to_owned),
            sink,
            publish: None,
        })
    }
}

pub(crate) struct Stems {
    requests: Vec<StemRequest>,
    files: Vec<AudioFile>,
}

impl Stems {
    pub(crate) const fn none() -> Self {
        Self {
            requests: Vec::new(),
            files: Vec::new(),
        }
    }

    pub(crate) fn open(
        project: &Project,
        requests: Vec<StemRequest>,
        quality: AudioQualityRequest,
        existing: ExistingOutput,
        frames: usize,
    ) -> Result<Self, HostPipelineError> {
        let sample_rate = project.settings.sample_rate;
        let mut encodings = Vec::with_capacity(requests.len());
        for (index, stem) in requests.iter().enumerate() {
            let known = match &stem.node {
                alpha2_model::AudioNodeRef::Track(id) => {
                    project.timeline.tracks.iter().any(|track| track.id == *id)
                }
                alpha2_model::AudioNodeRef::Bus(id) => {
                    project.audio.buses.iter().any(|bus| bus.id == *id)
                }
            };
            if !known {
                return Err(HostPipelineError::coded(
                    "INVALID_INPUT",
                    format!("stems[{index}].node: the project has no {}", stem.node),
                ));
            }
            let format = stem.format().map_err(|error| {
                HostPipelineError::coded(error.code, format!("stems[{index}].{}", error.message))
            })?;
            let encoding =
                AudioFileEncoding::resolve(format, stem.audio_quality.unwrap_or(quality));
            encoding.require_encoder()?;
            encoding.require_room(&format!("stems[{index}].output"), sample_rate, frames)?;
            encodings.push(encoding);
        }
        let mut files = Vec::with_capacity(requests.len());
        for (stem, encoding) in requests.iter().zip(encodings) {
            let output = OutputTarget {
                path: stem.output.clone(),
                existing,
            };
            files.push(AudioFile::open(&output, encoding, sample_rate)?);
        }
        Ok(Self { requests, files })
    }

    fn taps(&self) -> Vec<AudioTap> {
        self.requests.iter().map(StemRequest::audio_tap).collect()
    }

    fn seal(&mut self, cancel: &CancelToken) -> Result<(), HostPipelineError> {
        for file in &mut self.files {
            request_step(RequestSide::Output, "stem finish");
            file.sink
                .seal(cancel)
                .map_err(HostPipelineError::from_error)?;
        }
        Ok(())
    }

    pub(crate) fn publish(
        &mut self,
        cancel: &CancelToken,
        published_before: &[PathBuf],
    ) -> Result<(), HostPipelineError> {
        for index in 0..self.files.len() {
            request_step(RequestSide::Output, "stem publish");
            match self.files[index].sink.publish(cancel) {
                Ok(report) => self.files[index].publish = Some(report),
                Err(error) => {
                    let mut published = published_before.to_vec();
                    published.extend(self.published());
                    self.abort();
                    return Err(HostPipelineError::from_error(error).already_in_place(&published));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn published(&self) -> Vec<PathBuf> {
        self.files
            .iter()
            .filter(|file| file.publish.is_some())
            .map(|file| file.output.clone())
            .collect()
    }

    pub(crate) fn abort(&mut self) {
        for file in &mut self.files {
            if file.publish.is_none() {
                let _ = file.sink.abort_audio();
            }
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        Value::Array(
            self.requests
                .iter()
                .zip(&self.files)
                .map(|(stem, file)| {
                    json!({
                        "node": stem.node,
                        "tap": stem.tap,
                        "output": crate::host::written_path(&file.output),
                        "container": file.encoding.container().as_str(),
                        "audioCodec": file.encoding.audio_codec().as_str(),
                        "audioEncoder": file.encoder,
                        "audioRateControl": file.encoding.rate_json(),
                        "publish": crate::host::publish_json(file.publish),
                    })
                })
                .collect(),
        )
    }
}

pub(crate) struct AudioPass<'a> {
    pub(crate) snapshot: &'a EngineProject,
    pub(crate) project: &'a Project,
    pub(crate) assets: &'a HashMap<String, SourceLocation>,
    pub(crate) start_sample: i64,
    pub(crate) frames: usize,
    pub(crate) audio_window_bytes: crate::memory::ByteBudget,
    pub(crate) decoding: std::sync::Arc<crate::recovery::ExportDecoding>,
    pub(crate) cancel: &'a CancelToken,
}

#[derive(Default)]
pub(crate) struct AudioPassTimings {
    decode: Duration,
    mix: Duration,
    write: Duration,
    peak_window_bytes: u64,
}

impl AudioPass<'_> {
    fn run(
        &self,
        renderer: &mut AudioRenderer,
        mut main: Option<&mut AudioFile>,
        stems: &mut Stems,
        failure: &FailureContext,
        on_block: &mut dyn FnMut(usize) -> Result<(), HostPipelineError>,
    ) -> Result<AudioPassTimings, HostPipelineError> {
        let mut timings = AudioPassTimings::default();
        let mut sources = crate::audio::windowed_audio_sources(
            self.project,
            self.assets,
            self.project.settings.sample_rate,
            self.audio_window_bytes,
            std::sync::Arc::clone(&self.decoding),
        )?;
        failure.enter(ExportPhase::Decode, None);
        let settled = crate::audio::settle_mix(
            renderer,
            self.snapshot,
            &mut sources,
            self.start_sample,
            self.cancel,
        )?;
        timings.decode += settled.decode;
        timings.mix += settled.mix;
        let mut produced = 0_usize;
        while produced < self.frames {
            if self.cancel.is_cancelled() || crate::termination::requested().is_some() {
                self.cancel.cancel();
                return Err(HostPipelineError::cancelled(format!(
                    "native export was cancelled at audio sample {produced}"
                )));
            }
            failure.enter(ExportPhase::Decode, None);
            let count = (self.frames - produced).min(AUDIO_BLOCK_FRAMES);
            let offset = i64::try_from(produced).unwrap_or(i64::MAX);
            let absolute = self.start_sample.saturating_add(offset);
            let needs = renderer
                .audio_needs(self.snapshot, absolute, count)
                .map_err(HostPipelineError::from_error)?;
            let decode_started = Instant::now();
            request_step(RequestSide::Input, "audio windows");
            sources
                .prepare(&needs, self.cancel)
                .map_err(crate::audio::window_error)?;
            timings.decode += decode_started.elapsed();
            timings.peak_window_bytes = timings.peak_window_bytes.max(sources.peak_bytes());
            let mix_started = Instant::now();
            let status = renderer
                .render(
                    self.snapshot,
                    absolute,
                    count,
                    &sources,
                    TransportState::Playing,
                )
                .map_err(HostPipelineError::from_error)?;
            timings.mix += mix_started.elapsed();
            if !status.missing_sources.is_empty() {
                return Err(HostPipelineError::missing_input(format!(
                    "native audio mix is missing sources: {:?}",
                    status.missing_sources
                )));
            }
            failure.enter(ExportPhase::Encode, None);
            let write_started = Instant::now();
            request_step(RequestSide::Output, "audio encode");
            if let Some(main) = main.as_deref_mut() {
                let mut block = renderer.block(&status);
                block.start_sample = offset;
                main.sink
                    .write_audio(&block, self.cancel)
                    .map_err(HostPipelineError::from_error)?;
            }
            for (index, stem) in stems.files.iter_mut().enumerate() {
                let mut block = renderer.tap_block(index, &status).ok_or_else(|| {
                    HostPipelineError::new(format!("the mix holds no tap for stem {index}"))
                })?;
                block.start_sample = offset;
                stem.sink
                    .write_audio(&block, self.cancel)
                    .map_err(HostPipelineError::from_error)?;
            }
            timings.write += write_started.elapsed();
            produced += count;
            on_block(produced)?;
        }
        Ok(timings)
    }
}

pub(crate) fn render_stems(
    pass: &AudioPass<'_>,
    requests: Vec<StemRequest>,
    quality: AudioQualityRequest,
    existing: ExistingOutput,
    failure: &FailureContext,
    progress: &mut dyn FnMut(Progress) -> Result<(), HostError>,
) -> Result<Stems, HostPipelineError> {
    let mut stems = Stems::open(pass.project, requests, quality, existing, pass.frames)?;
    let written = (|| {
        let mut renderer =
            AudioRenderer::with_taps(pass.snapshot, 2, AUDIO_BLOCK_FRAMES, &stems.taps())
                .map_err(HostPipelineError::from_error)?;
        pass.run(
            &mut renderer,
            None,
            &mut stems,
            failure,
            &mut sound_progress(Progress::samples, pass.frames, progress),
        )?;
        failure.enter(ExportPhase::Mux, None);
        stems.seal(pass.cancel)
    })();
    match written {
        Ok(()) => {
            failure.enter(ExportPhase::Prepare, None);
            Ok(stems)
        }
        Err(error) => {
            stems.abort();
            Err(error)
        }
    }
}

pub(crate) fn sound_progress(
    phase: fn(u64, u64) -> Progress,
    frames: usize,
    progress: &mut dyn FnMut(Progress) -> Result<(), HostError>,
) -> impl FnMut(usize) -> Result<(), HostPipelineError> {
    let total = u64::try_from(frames).unwrap_or(u64::MAX);
    let mut reported = 0_usize;
    move |produced| {
        if produced - reported >= PROGRESS_INTERVAL_FRAMES && produced < frames {
            reported = produced;
            progress(phase(u64::try_from(produced).unwrap_or(u64::MAX), total))
                .map_err(|error| HostPipelineError::coded(error.code, error.message))?;
        }
        Ok(())
    }
}

struct AudioExport {
    failure: FailureContext,
    memory: crate::memory::MemoryPolicy,
    remote: Option<crate::remote_media::RemoteInputs>,
}

pub(crate) fn handle(
    request: &ExportRequest,
    policy: VideoDecodePolicy,
    progress: &mut dyn FnMut(Progress) -> Result<(), HostError>,
) -> Result<Value, HostError> {
    let mut export = AudioExport {
        failure: FailureContext::default(),
        memory: crate::memory::MemoryPolicy::default(),
        remote: None,
    };
    export.failure.begin();
    let assets = request.assets.clone();
    let prepared = export.prepare(request, policy);
    let exported = prepared.and_then(|prepared| {
        let pipeline_failure = crate::encode::PipelineFailure::default();
        let watchdog = crate::memory::MemoryWatchdog::start(pipeline_failure.clone());
        let written = export
            .write(request, &prepared, progress)
            .map_err(|error| pipeline_failure.report(error));
        drop(watchdog);
        written
            .map(|mut result| {
                result["media"] = Value::Object(prepared.selections);
                result["memoryPolicy"] = export.memory.to_json();
                if let Some(remote) = &export.remote {
                    remote.add_performance(&mut result);
                }
                result["decodeDiagnostics"] = export.failure.decode_diagnostics();
                result
            })
            .map_err(|error| {
                let position = error.phase();
                let error = crate::termination::cancelled_by_request_or_termination(error);
                let error = crate::remote_media::name_source(HostError::from(error), &assets);
                export.attach_failure(error, position)
            })
    });
    export.remote = None;
    exported
}

struct Prepared {
    project: RequestProject,
    paths: HashMap<String, SourceLocation>,
    selections: serde_json::Map<String, Value>,
    format: AudioFileFormat,
}

impl AudioExport {
    fn prepare(
        &mut self,
        request: &ExportRequest,
        policy: VideoDecodePolicy,
    ) -> Result<Prepared, HostError> {
        let format = request
            .audio_format()
            .map_err(|error| self.attach_failure(error.into(), None))?;
        let mut asset_ids = request.assets.keys().cloned().collect::<Vec<_>>();
        asset_ids.sort();
        self.failure.note(
            "request",
            json!({
                "startTicks": request.start_ticks.to_string(),
                "endTicks": request.end_ticks.to_string(),
                "frameRate": { "num": request.frame_rate.num, "den": request.frame_rate.den },
                "includeAudio": request.include_audio,
                "includeVideo": false,
                "media": match request.media {
                    crate::protocol::ExportMedia::Original => "original",
                    crate::protocol::ExportMedia::Proxies => "proxies",
                },
                "audioCodec": format.codec.as_str(),
                "stems": request.stems.len(),
                "assets": asset_ids,
            }),
        );
        let decoding = crate::recovery::ExportDecoding::from_env()
            .map_err(|error| self.attach_failure(HostError::invalid_input(error), None))?;
        self.failure.begin_decoding(decoding);
        self.memory = crate::memory::MemoryPolicy::resolve_on(
            request.memory,
            &crate::memory::machine_capacity(),
            None,
        )
        .map_err(|error| self.attach_failure(HostError::invalid_input(error), None))?;
        self.failure.note("memoryPolicy", self.memory.to_json());
        self.remote = crate::remote_media::RemoteInputs::for_request(
            &request.assets,
            &request.resources,
            self.memory.remote_cache_bytes(),
            request.remote_content_hash,
        )
        .map_err(|error| self.attach_failure(error, None))?;
        let inputs = crate::request_inputs::RequestInputs {
            assets: &request.assets,
            proxies: &request.proxies,
            frames: &request.frames,
            resources: &request.resources,
            effect_assets: &request.effect_assets,
            font_files: &request.font_files,
            remote_content_hash: request.remote_content_hash,
        };
        let outputs = std::iter::once(&request.output)
            .chain(request.stems.iter().map(|stem| &stem.output))
            .map(|output| claimed_names(output))
            .collect::<Vec<_>>();
        inputs
            .refuse_outputs(&outputs, &[])
            .map_err(|error| self.attach_failure(error, None))?;
        request_step(RequestSide::Input, "conform");
        let project = RequestProject::read(request.project.text())
            .map_err(|error| self.attach_failure(error.into(), None))?;
        let resolved = crate::host::request_media(
            project.document(),
            &request.assets,
            &request.proxies,
            &request.frames,
            request.media.purpose(),
            &crate::host::conform_hardware(policy),
            None,
            self.remote.as_ref(),
        )
        .map_err(|error| self.attach_failure(error, None))?;
        if !resolved.report.ready {
            let error = HostError::new(
                "CONFORM_FAILED",
                crate::assets::blocking_summary(&resolved.report),
            )
            .with_details(json!(resolved.report));
            return Err(self.attach_failure(error, None));
        }
        Ok(Prepared {
            project,
            selections: crate::host::media_selections(&resolved.report),
            paths: resolved.paths,
            format,
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one export from its range to its result"
    )]
    fn write(
        &self,
        request: &ExportRequest,
        prepared: &Prepared,
        progress: &mut dyn FnMut(Progress) -> Result<(), HostError>,
    ) -> Result<Value, HostPipelineError> {
        let started = Instant::now();
        let snapshot = prepared.project.snapshot()?;
        let project = prepared.project.document();
        let rate = FrameRate::new(request.frame_rate.num, request.frame_rate.den)
            .map_err(HostPipelineError::from_error)?;
        let range = TimeRange::new(
            MediaTime::from_ticks(request.start_ticks),
            MediaTime::from_ticks(request.end_ticks),
        )
        .map_err(HostPipelineError::from_error)?;
        let effective_range = alpha2_engine::export_effective_range(range, rate)
            .map_err(HostPipelineError::from_error)?;
        let sample_rate = project.settings.sample_rate;
        let window = alpha2_engine::export_audio_window(effective_range, sample_rate)
            .map_err(HostPipelineError::from_error)?;
        if request.loudness.is_some()
            && !project
                .sources
                .iter()
                .any(alpha2_model::MediaSource::is_audible)
        {
            return Err(crate::host::loudness_without_audio());
        }
        let encoding = AudioFileEncoding::resolve(prepared.format, request.audio_quality);
        encoding.require_encoder()?;
        encoding.require_room("output", sample_rate, window.frames)?;
        let cancel = crate::termination::export_cancel();
        let existing = if request.overwrite {
            ExistingOutput::Replace
        } else {
            ExistingOutput::Refuse
        };
        let mut stems = Stems::open(
            project,
            request.stems.clone(),
            request.audio_quality,
            existing,
            window.frames,
        )?;
        let output = OutputTarget {
            path: request.output.clone(),
            existing,
        };
        let opened = AudioFile::open(&output, encoding, sample_rate).and_then(|main| {
            let renderer = AudioRenderer::with_taps(snapshot, 2, AUDIO_BLOCK_FRAMES, &stems.taps())
                .map_err(HostPipelineError::from_error)?;
            Ok((main, renderer))
        });
        let (mut main, mut renderer) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                stems.abort();
                return Err(error);
            }
        };
        self.failure.note("videoPipeline", Value::Null);
        self.failure.note("videoEncoder", Value::Null);
        self.failure.note("audioEncoder", json!(main.encoder));
        let pass = AudioPass {
            snapshot,
            project,
            assets: &prepared.paths,
            start_sample: window.start_sample,
            frames: window.frames,
            audio_window_bytes: self.memory.audio_window.byte_budget(),
            decoding: self.failure.decoding(),
            cancel: &cancel,
        };
        let total = u64::try_from(window.frames).unwrap_or(u64::MAX);
        let mut loudness_time = Duration::ZERO;
        let mut setup = Duration::ZERO;
        let mut finish_started = Instant::now();
        let written = (|| {
            let loudness_started = Instant::now();
            let loudness_report = request
                .loudness
                .map(|loudness| self.normalize(&mut renderer, &pass, loudness, progress))
                .transpose()?;
            loudness_time = loudness_started.elapsed();
            setup = started.elapsed();
            let timings = pass.run(
                &mut renderer,
                Some(&mut main),
                &mut stems,
                &self.failure,
                &mut sound_progress(Progress::samples, window.frames, progress),
            )?;
            self.failure.enter(ExportPhase::Mux, None);
            progress(Progress::finalizing(total, total))
                .map_err(|error| HostPipelineError::coded(error.code, error.message))?;
            finish_started = Instant::now();
            stems.seal(&cancel)?;
            request_step(RequestSide::Output, "audio finish");
            main.sink
                .seal(&cancel)
                .map_err(HostPipelineError::from_error)?;
            Ok::<_, HostPipelineError>((loudness_report, timings))
        })();
        let (loudness_report, timings) = match written {
            Ok(written) => written,
            Err(error) => {
                stems.abort();
                let _ = main.sink.abort_audio();
                return Err(error);
            }
        };
        if let Err(error) = stems.publish(&cancel, &[]) {
            let _ = main.sink.abort_audio();
            return Err(error);
        }
        request_step(RequestSide::Output, "audio publish");
        main.publish = Some(main.sink.publish(&cancel).map_err(|error| {
            HostPipelineError::from_error(error).already_in_place(&stems.published())
        })?);
        let finish = finish_started.elapsed();
        let elapsed = started.elapsed();
        let mut result = audio_only_metadata(elapsed.as_secs_f64() * 1_000.0);
        result["frames"] = json!(0);
        result["audio"] = json!(true);
        result["audioFrames"] = json!(main.sink.frames_written());
        result["container"] = json!(encoding.container().as_str());
        result["output"] = json!(crate::host::written_path(&main.output));
        result["publish"] = crate::host::publish_json(main.publish);
        result["videoPipeline"] = Value::Null;
        result["videoCodec"] = Value::Null;
        result["videoEncoder"] = Value::Null;
        result["videoRateControl"] = Value::Null;
        result["audioCodec"] = json!(encoding.audio_codec().as_str());
        result["audioEncoder"] = json!(main.encoder);
        result["audioRateControl"] = encoding.rate_json();
        result["effectiveRange"] = crate::host::effective_range_json(effective_range);
        result["loudness"] =
            crate::host::finish_loudness(loudness_report.as_ref(), Some(&renderer));
        result["stems"] = stems.to_json();
        let seconds = elapsed.as_secs_f64().max(f64::EPSILON);
        #[expect(clippy::cast_precision_loss, reason = "a sample count, for a ratio")]
        let audio_seconds = window.frames as f64 / f64::from(sample_rate);
        result["performance"] = json!({
            "setupMs": setup.as_secs_f64() * 1_000.0,
            "loudnessMs": loudness_time.as_secs_f64() * 1_000.0,
            "audioDecodeMs": timings.decode.as_secs_f64() * 1_000.0,
            "audioMixMs": timings.mix.as_secs_f64() * 1_000.0,
            "audioWriteMs": timings.write.as_secs_f64() * 1_000.0,
            "finishMs": finish.as_secs_f64() * 1_000.0,
            "peakAudioWindowBytes": timings.peak_window_bytes,
            "realTimeFactor": audio_seconds / seconds,
        });
        Ok(result)
    }

    fn normalize(
        &self,
        renderer: &mut AudioRenderer,
        pass: &AudioPass<'_>,
        loudness: LoudnessRequest,
        progress: &mut dyn FnMut(Progress) -> Result<(), HostError>,
    ) -> Result<alpha2_host_media::LoudnessOutcome, HostPipelineError> {
        crate::host::normalize_export_audio(
            renderer,
            pass.snapshot,
            pass.project,
            pass.assets,
            alpha2_engine::ExportAudioWindow {
                start_sample: pass.start_sample,
                frames: pass.frames,
            },
            loudness,
            pass.cancel,
            pass.audio_window_bytes,
            &self.failure.decoding(),
            progress,
        )
    }

    fn attach_failure(
        &self,
        error: HostError,
        position: Option<(ExportPhase, Option<u64>)>,
    ) -> HostError {
        let position = position.unwrap_or_else(|| self.failure.position());
        let gpu = alpha2_gpu::GpuDiagnosticSnapshot::default();
        let mut diagnostics = self.failure.facts();
        diagnostics.insert("gpu".to_owned(), crate::failure::gpu_json(&gpu));
        diagnostics.insert(
            "memory".to_owned(),
            json!({ "process": crate::failure::process_memory_json() }),
        );
        diagnostics.insert("environment".to_owned(), environment_json());
        let mut failure = crate::failure::failure_json(
            error.code,
            &error.message,
            error.evidence.map(crate::error::Evidence::as_str),
            position,
            &gpu,
            diagnostics,
        );
        crate::failure::apply_error_details(&mut failure, error.details.as_ref());
        error.with_failure(failure)
    }
}

fn environment_json() -> Value {
    json!({
        "hostVersion": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "osVersion": alpha2_os::os_version(),
        "arch": std::env::consts::ARCH,
        "features": {
            "hwdecode": cfg!(feature = "hwdecode"),
            "hwencode": cfg!(feature = "hwencode"),
            "extensions": cfg!(feature = "extensions"),
        },
        "adapter": Value::Null,
        "ffmpeg": alpha2_native::ffmpeg_runtime_identity().version,
        "renderer": Value::Null,
    })
}

fn audio_only_metadata(render_ms: f64) -> Value {
    let ffmpeg = alpha2_native::ffmpeg_runtime_identity();
    json!({
        "renderMs": render_ms,
        "renderer": Value::Null,
        "adapter": Value::Null,
        "osVersion": alpha2_os::os_version(),
        "ffmpegVersion": ffmpeg.version,
        "ffmpegConfiguration": ffmpeg.configuration,
        "ffmpegPinnedSdkRelease": ffmpeg.pinned_sdk_release,
        "ffmpegPinnedSdkMismatch": ffmpeg.pinned_sdk_mismatch(),
    })
}

#[cfg(test)]
#[path = "audio_export_tests.rs"]
mod tests;
