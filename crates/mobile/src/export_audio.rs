//! Files that hold sound only: an export without video, and the stems of any export.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use alpha2_container::{MatroskaFlavor, MatroskaWriter, Mp4Flavor, Mp4Writer, WavShape, WavWriter};
use alpha2_engine::{AudioTap, EngineProject, MAX_AUDIO_TAPS, TapPoint};
use alpha2_host_media::audio_file::{AudioFileEncoding, AudioFileSink};
use alpha2_host_media::audio_stream::AudioStream;
use alpha2_host_media::encode::AudioEncodeConfig;
use alpha2_host_media::partial::{
    ExistingOutput, OutputTarget, PartialOutput, SeekNeed, TakenNames, claimed_names,
};
use alpha2_host_media::recovery::DecodeReport;
use alpha2_host_media::{LoudnessOutcome, LoudnessTarget};
use alpha2_host_pipeline::audio_windows::AudioWindowError;
use alpha2_host_pipeline::export::FrameBudget;
use alpha2_host_pipeline::{ProjectAudioError, ProjectAudioRequest};
use alpha2_media::{
    AudioBlock, AudioBlockSink, CancelToken, Container, ContainerError, EncodeError,
    ExportAudioCodec, ExportFormatRequest, SpeakerLayout,
};
use alpha2_model::{AudioNodeRef, MediaSource, Project};
use serde_json::{Value, json};

use crate::error::Alpha2Error;
use crate::export::{AUDIO_BLOCK, AUDIO_WINDOW_BYTES, MediaBackends, audio_windows, failed};
use crate::export_lanes::{ShrinkingWindows, SoundCount};
use crate::export_options::{self, AudioQuality, ResolvedAudioRate};
use crate::inputs::Reads;
use crate::platform::ExportJob;
use crate::session::{ExportOutcome, ExportProgressEvent, ExportRequest};

/// A track or a bus of the project's mix, by its id.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum AudioNode {
    /// A track.
    Track {
        /// The track's id.
        id: String,
    },
    /// A bus.
    Bus {
        /// The bus's id.
        id: String,
    },
}

/// Where a stem reads its track or bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum StemTap {
    /// After the effects, before the fader and pan.
    PreFader,
    /// After the fader and pan: what the track or bus puts on its output.
    PostFader,
}

/// One stem of an export: a track's or a bus's signal written as its own audio file over the
/// export's range, read before the master (no master effects, gain, normalization or limiter).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct StemRequest {
    /// The track or bus.
    pub node: AudioNode,
    /// Where its signal is read; after the fader when unset.
    #[uniffi(default = None)]
    pub tap: Option<StemTap>,
    /// The file written; its extension names the container.
    pub output_path: String,
    /// `aac`, `opus`, `pcm-f32`, `pcm-s24` or `pcm-s16`; the container's default when unset.
    #[uniffi(default = None)]
    pub audio_codec: Option<String>,
    /// The audio rate of an encoded stem; the export's `audio_quality` when unset.
    #[uniffi(default = None)]
    pub audio_quality: Option<AudioQuality>,
}

pub(crate) fn parse_audio(name: &str) -> Result<ExportAudioCodec, Alpha2Error> {
    ExportAudioCodec::ALL
        .into_iter()
        .find(|codec| codec.as_str() == name)
        .ok_or_else(|| Alpha2Error::invalid(format!("audioCodec: unknown codec {name}")))
}

pub(crate) fn check(request: &ExportRequest) -> Result<(), Alpha2Error> {
    let include_video = request.include_video.unwrap_or(true);
    if !include_video && !request.include_audio {
        return Err(Alpha2Error::invalid(
            "includeVideo: false writes the export's audio alone and needs includeAudio: true",
        ));
    }
    if !request.stems.is_empty() && !request.include_audio {
        return Err(Alpha2Error::invalid(
            "stems are written from the export's audio and need includeAudio: true",
        ));
    }
    if !include_video && request.bit_depth.is_some() {
        return Err(Alpha2Error::invalid(
            "bitDepth describes the export's video, and includeVideo is false",
        ));
    }
    let stems = request.stems.iter().map(|stem| &stem.output_path);
    request
        .inputs()
        .refuse_outputs(std::iter::once(&request.output_path).chain(stems))
}

#[derive(Clone, Debug)]
struct AudioOutput {
    path: PathBuf,
    container: Container,
    codec: ExportAudioCodec,
    rate: Option<ResolvedAudioRate>,
}

impl AudioOutput {
    fn resolve(
        container: Option<Container>,
        path: &Path,
        codec: Option<ExportAudioCodec>,
        quality: Option<&AudioQuality>,
    ) -> Result<Self, Alpha2Error> {
        let extension = path
            .extension()
            .map_or(Some(""), std::ffi::OsStr::to_str)
            .ok_or_else(|| Alpha2Error::invalid("output path is not UTF-8"))?;
        let format = alpha2_media::resolve_export_format(&ExportFormatRequest {
            container,
            output_extension: Some(extension),
            video: None,
            audio: codec,
            include_video: false,
            include_audio: true,
        })
        .map_err(|error| Alpha2Error::invalid(field_message(&error)))?;
        Ok(Self {
            path: path.to_path_buf(),
            container: format.container,
            codec: format.audio,
            rate: format
                .audio
                .encoded()
                .map(|codec| export_options::audio_rate(quality, codec))
                .transpose()?,
        })
    }

    fn check_length(
        &self,
        field: &str,
        sample_rate: u32,
        frames: usize,
    ) -> Result<(), Alpha2Error> {
        let (Container::Wav, Some(samples)) = (self.container, self.codec.pcm()) else {
            return Ok(());
        };
        WavShape {
            sample_rate,
            channels: 2,
            bytes_per_sample: samples.bits() / 8,
            extensible: false,
        }
        .data_bytes(u64::try_from(frames).unwrap_or(u64::MAX))
        .map(drop)
        .map_err(|error| Alpha2Error::invalid(format!("{field}: {error}")))
    }

    fn open(
        &self,
        media: &MediaBackends,
        sample_rate: u32,
        existing: ExistingOutput,
        cancel: &CancelToken,
    ) -> Result<(PartialOutput, AudioFileSink), EncodeError> {
        let encoding = match (self.codec.pcm(), self.codec.encoded(), self.rate) {
            (Some(samples), _, _) => AudioFileEncoding::Pcm {
                samples,
                sample_rate,
                speakers: SpeakerLayout::STEREO,
            },
            (None, Some(codec), Some(rate)) => {
                let config = AudioEncodeConfig {
                    codec,
                    project_rate: sample_rate,
                    speakers: SpeakerLayout::STEREO,
                    bitrate: rate.bitrate,
                };
                AudioFileEncoding::Encoded(media.audio_encoders.open(&config)?, config)
            }
            _ => {
                return Err(EncodeError::Adapter(format!(
                    "audio codec {} resolved without a rate",
                    self.codec
                )));
            }
        };
        let partial = PartialOutput::claim(
            &OutputTarget {
                path: self.path.clone(),
                existing,
            },
            SeekNeed::Required,
        )?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(partial.write_path())
            .map_err(|error| EncodeError::Output(error.to_string()))?;
        let writer: Box<dyn alpha2_container::ContainerWriter> = match self.container {
            Container::Mp4 => Box::new(Mp4Writer::create(file, Mp4Flavor::Mp4)),
            Container::Mov => Box::new(Mp4Writer::create(file, Mp4Flavor::Mov)),
            Container::Mkv => Box::new(MatroskaWriter::create(file, MatroskaFlavor::Matroska)),
            Container::Webm => Box::new(MatroskaWriter::create(file, MatroskaFlavor::WebM)),
            Container::Wav => Box::new(WavWriter::create(file)),
        };
        let sink = AudioFileSink::new(writer, encoding, cancel.clone())?;
        Ok((partial, sink))
    }

    fn report(&self, sink: &AudioFileSink) -> Value {
        json!({
            "container": self.container.as_str(),
            "audioCodec": self.codec.as_str(),
            "audioEncoder": sink.encoder_name(),
            "audioBitrate": sink.bitrate(),
            "audioRateControl": self.rate.map(ResolvedAudioRate::to_json),
        })
    }
}

pub(crate) fn field_message(error: &ContainerError) -> String {
    format!("{}: {error}", error.field())
}

pub(crate) struct Stem {
    tap: AudioTap,
    node: AudioNodeRef,
    output: AudioOutput,
}

pub(crate) fn stems(request: &ExportRequest, project: &Project) -> Result<Vec<Stem>, Alpha2Error> {
    if request.stems.len() > MAX_AUDIO_TAPS {
        return Err(Alpha2Error::invalid(format!(
            "stems has {} entries; an export writes at most {MAX_AUDIO_TAPS}",
            request.stems.len()
        )));
    }
    let main = PathBuf::from(&request.output_path);
    let mut outputs = TakenNames::default();
    outputs
        .take(&claimed_names(&main))
        .map_err(|shared| Alpha2Error::invalid(shared.to_string()))?;
    let mut stems = Vec::with_capacity(request.stems.len());
    for (index, stem) in request.stems.iter().enumerate() {
        if stem.output_path.is_empty() {
            return Err(Alpha2Error::invalid(format!(
                "stems[{index}].output must not be empty"
            )));
        }
        let path = PathBuf::from(&stem.output_path);
        let prefixed = |error: Alpha2Error| match error {
            Alpha2Error::InvalidInput { problems } => Alpha2Error::InvalidInput {
                problems: problems
                    .into_iter()
                    .map(|problem| format!("stems[{index}].{problem}"))
                    .collect(),
            },
            error => error,
        };
        let codec = stem
            .audio_codec
            .as_deref()
            .map(parse_audio)
            .transpose()
            .map_err(prefixed)?;
        let quality = stem
            .audio_quality
            .as_ref()
            .or(request.audio_quality.as_ref());
        let output = AudioOutput::resolve(None, &path, codec, quality).map_err(prefixed)?;
        outputs.take(&claimed_names(&path)).map_err(|shared| {
            Alpha2Error::invalid(format!(
                "stems[{index}].output: two outputs of the export write one file: {shared}"
            ))
        })?;
        let node = match &stem.node {
            AudioNode::Track { id } => alpha2_model::TrackId::new(id.clone())
                .ok()
                .filter(|id| project.timeline.tracks.iter().any(|track| track.id == *id))
                .map(AudioNodeRef::Track),
            AudioNode::Bus { id } => alpha2_model::BusId::new(id.clone())
                .ok()
                .filter(|id| project.audio.buses.iter().any(|bus| bus.id == *id))
                .map(AudioNodeRef::Bus),
        }
        .ok_or_else(|| {
            let (kind, id) = match &stem.node {
                AudioNode::Track { id } => ("track", id),
                AudioNode::Bus { id } => ("bus", id),
            };
            Alpha2Error::invalid(format!(
                "stems[{index}].node: the project has no {kind} {id}"
            ))
        })?;
        stems.push(Stem {
            tap: AudioTap {
                node: node.clone(),
                point: match stem.tap {
                    Some(StemTap::PreFader) => TapPoint::PreFader,
                    Some(StemTap::PostFader) | None => TapPoint::PostFader,
                },
            },
            node,
            output,
        });
    }
    Ok(stems)
}

pub(crate) fn check_stem_lengths(
    stems: &[Stem],
    sample_rate: u32,
    frames: usize,
) -> Result<(), Alpha2Error> {
    stems.iter().enumerate().try_for_each(|(index, stem)| {
        let field = format!("stems[{index}].output");
        stem.output.check_length(&field, sample_rate, frames)
    })
}

fn check_lengths(
    output: &AudioOutput,
    stems: &[Stem],
    sample_rate: u32,
    frames: usize,
) -> Result<(), Alpha2Error> {
    output.check_length("outputPath", sample_rate, frames)?;
    check_stem_lengths(stems, sample_rate, frames)
}

pub(crate) struct OpenStems {
    stems: Vec<Stem>,
    files: Vec<(PartialOutput, AudioFileSink)>,
}

impl OpenStems {
    pub(crate) fn open(
        stems: Vec<Stem>,
        media: &MediaBackends,
        sample_rate: u32,
        existing: ExistingOutput,
        cancel: &CancelToken,
    ) -> Result<Self, EncodeError> {
        let files = stems
            .iter()
            .map(|stem| stem.output.open(media, sample_rate, existing, cancel))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { stems, files })
    }

    pub(crate) fn taps(&self) -> Vec<AudioTap> {
        self.stems.iter().map(|stem| stem.tap.clone()).collect()
    }

    pub(crate) fn sinks(&mut self) -> Vec<&mut dyn AudioBlockSink> {
        self.files
            .iter_mut()
            .map(|(_, sink)| sink as &mut dyn AudioBlockSink)
            .collect()
    }

    pub(crate) fn seal(self) -> Result<SealedStems, EncodeError> {
        let mut report = Vec::with_capacity(self.stems.len());
        let mut partials = Vec::with_capacity(self.files.len());
        for (stem, (partial, sink)) in self.stems.iter().zip(self.files) {
            let mut entry = stem.output.report(&sink);
            entry["node"] = json!(stem.node);
            entry["tap"] = json!(stem.tap.point);
            entry["output"] = json!(stem.output.path.to_string_lossy());
            sink.finish()?;
            report.push(entry);
            partials.push((partial, stem.output.path.clone()));
        }
        Ok(SealedStems { report, partials })
    }
}

pub(crate) struct SealedStems {
    report: Vec<Value>,
    partials: Vec<(PartialOutput, PathBuf)>,
}

impl SealedStems {
    pub(crate) fn publish(
        self,
        cancel: &CancelToken,
    ) -> Result<(Value, Vec<PathBuf>), EncodeError> {
        let mut published = Vec::with_capacity(self.partials.len());
        for (mut partial, path) in self.partials {
            partial
                .finish(cancel)
                .map_err(|error| already_in_place(error, &published))?;
            published.push(path);
        }
        Ok((Value::Array(self.report), published))
    }
}

pub(crate) fn already_in_place(error: EncodeError, published: &[PathBuf]) -> EncodeError {
    if published.is_empty() {
        return error;
    }
    let listed = published
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let suffix = |message: String| format!("{message}; already in place: {listed}");
    match error {
        EncodeError::Adapter(message) => EncodeError::Adapter(suffix(message)),
        EncodeError::Output(message) => EncodeError::Output(suffix(message)),
        EncodeError::OutputInUse(message) => EncodeError::OutputInUse(suffix(message)),
        EncodeError::Publish { message, kept } => EncodeError::Publish {
            message: suffix(message),
            kept,
        },
        EncodeError::EncoderRejected {
            encoder,
            frame,
            message,
        } => EncodeError::EncoderRejected {
            encoder,
            frame,
            message: suffix(message),
        },
        EncodeError::Gpu { fault, message } => EncodeError::Gpu {
            fault,
            message: suffix(message),
        },
        EncodeError::EncodersRefused { message, refusals } => EncodeError::EncodersRefused {
            message: suffix(message),
            refusals,
        },
        error => error,
    }
}

pub(crate) struct MixSources<'a> {
    measured_first: Option<(LoudnessTarget, ShrinkingWindows<'a, AudioStream>)>,
    written: ShrinkingWindows<'a, AudioStream>,
}

impl<'a> MixSources<'a> {
    pub(crate) fn open(
        (project, assets): (&Project, &HashMap<String, PathBuf>),
        media: &MediaBackends,
        loudness: Option<LoudnessTarget>,
        budget: &'a FrameBudget,
        report_of_written: &Arc<DecodeReport>,
    ) -> Result<Self, Alpha2Error> {
        let windows = |report| {
            let windows = audio_windows(
                project,
                assets,
                Arc::clone(&media.audio_decoders),
                (project.settings.sample_rate, AUDIO_WINDOW_BYTES),
                report,
            )?;
            Ok::<_, Alpha2Error>(ShrinkingWindows::new(windows, budget))
        };
        Ok(Self {
            measured_first: loudness
                .map(|target| Ok::<_, Alpha2Error>((target, windows(None)?)))
                .transpose()?,
            written: windows(Some(Arc::clone(report_of_written)))?,
        })
    }
}

pub(crate) fn mix(
    snapshot: &EngineProject,
    request: &ProjectAudioRequest<'_>,
    MixSources {
        measured_first,
        mut written,
    }: MixSources<'_>,
    sinks: (&mut dyn AudioBlockSink, &mut [&mut dyn AudioBlockSink]),
    cancel: &CancelToken,
    measured: impl FnMut(usize) -> Result<(), ProjectAudioError>,
) -> Result<Option<LoudnessOutcome>, ProjectAudioError> {
    match measured_first {
        Some((target, metering)) => alpha2_host_pipeline::render_project_audio_normalized(
            snapshot,
            request,
            (target, Box::new(metering)),
            &mut written,
            sinks,
            cancel,
            measured,
        )
        .map(Some),
        None => alpha2_host_pipeline::render_project_audio_with_taps(
            snapshot,
            request,
            &mut written,
            sinks.0,
            sinks.1,
            cancel,
        )
        .map(|()| None),
    }
}

pub(crate) fn mix_error(error: ProjectAudioError) -> Alpha2Error {
    match error {
        ProjectAudioError::InvalidInput => Alpha2Error::invalid(error.to_string()),
        ProjectAudioError::Sink(error) => error.into(),
        ProjectAudioError::Engine(error) => failed(error.code().as_str(), error.to_string()),
        ProjectAudioError::MissingSources(_) => failed("MISSING_INPUT", error.to_string()),
        ProjectAudioError::Sources(error) => match error.downcast::<AudioWindowError>() {
            Ok(window) => match *window {
                AudioWindowError::MissingInput(why) => failed("MISSING_INPUT", why),
                AudioWindowError::ResourceLimit(why) => failed("RESOURCE_LIMIT", why),
                AudioWindowError::Decode(decode) => decode.into(),
                AudioWindowError::Broken(why) => failed("INTERNAL", why),
            },
            Err(error) => failed("ALPHA2_ERROR", error.to_string()),
        },
        other => failed("ALPHA2_ERROR", other.to_string()),
    }
}

struct Progressing<'a> {
    sink: &'a mut AudioFileSink,
    job: &'a ExportJob,
    count: &'a SoundCount,
}

fn tell(job: &ExportJob, count: &SoundCount) {
    job.progress.report(
        ExportProgressEvent {
            frames_done: 0,
            frames_total: 0,
            sound_done: count.done(),
            sound_total: count.total(),
        },
        &job.cancel,
    );
}

fn measure_step(job: &ExportJob, count: &SoundCount, done: usize) {
    job.paused.wait_while_paused(&job.cancel, &job.held);
    if done > 0 {
        count.measured(done);
        tell(job, count);
    }
}

impl AudioBlockSink for Progressing<'_> {
    fn write_audio(&mut self, block: &AudioBlock, cancel: &CancelToken) -> Result<(), EncodeError> {
        self.job
            .paused
            .wait_while_paused(&self.job.cancel, &self.job.held);
        self.sink.write_audio(block, cancel)?;
        self.count.mixed(block);
        tell(self.job, self.count);
        Ok(())
    }

    fn finish_audio(&mut self, cancel: &CancelToken) -> Result<(), EncodeError> {
        self.sink.finish_audio(cancel)
    }

    fn abort_audio(&mut self) -> Result<(), EncodeError> {
        self.sink.abort_audio()
    }
}

pub(crate) fn export_without_video(
    job: &ExportJob,
    media: &MediaBackends,
    (project, snapshot, range): (&Project, &EngineProject, alpha2_time::TimeRange),
    (container, codec): (Container, ExportAudioCodec),
) -> Result<ExportOutcome, Alpha2Error> {
    let request = &job.request;
    let settings = &project.settings;
    let rate = export_options::frame_rate(request.frame_rate, settings.frame_rate)?;
    export_options::check_audio_quality(request.audio_quality.as_ref())?;
    let audible = project.sources.iter().any(MediaSource::is_audible);
    let loudness = export_options::loudness(request.loudness, true, audible)?;
    let output = AudioOutput::resolve(
        Some(container),
        Path::new(&request.output_path),
        Some(codec),
        request.audio_quality.as_ref(),
    )?;
    let stems = stems(request, project)?;
    let effective = alpha2_engine::export_effective_range(range, rate)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    let window = alpha2_engine::export_audio_window(effective, settings.sample_rate)
        .map_err(|error| failed(error.code().as_str(), error.to_string()))?;
    request.inputs().require(
        project,
        Reads {
            sound: true,
            ..Reads::default()
        },
    )?;
    check_lengths(&output, &stems, settings.sample_rate, window.frames)?;
    let assets = request
        .assets
        .iter()
        .map(|(id, path)| (id.clone(), PathBuf::from(path)))
        .collect::<HashMap<_, _>>();
    let decoded = Arc::new(DecodeReport::default());
    let sources = MixSources::open((project, &assets), media, loudness, &job.budget, &decoded)?;
    let existing = if request.overwrite {
        ExistingOutput::Replace
    } else {
        ExistingOutput::Refuse
    };
    let (mut partial, mut sink) =
        output.open(media, settings.sample_rate, existing, &job.cancel)?;
    let mut stems = OpenStems::open(stems, media, settings.sample_rate, existing, &job.cancel)?;
    let taps = stems.taps();
    let count = SoundCount::new(
        u64::try_from(window.frames).unwrap_or(u64::MAX),
        loudness.is_some(),
    );
    let loudness = {
        let mut tap_sinks = stems.sinks();
        mix(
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
                &mut Progressing {
                    sink: &mut sink,
                    job,
                    count: &count,
                },
                &mut tap_sinks,
            ),
            &job.cancel,
            |done| {
                measure_step(job, &count, done);
                Ok(())
            },
        )
        .map_err(mix_error)?
    };
    let audio_frames = sink.frames_written();
    let mut report = output.report(&sink);
    let stems = stems.seal()?;
    sink.finish()?;
    let (stems, published) = stems.publish(&job.cancel)?;
    partial
        .finish(&job.cancel)
        .map_err(|error| already_in_place(error, &published))?;
    report["videoCodec"] = Value::Null;
    report["videoEncoder"] = Value::Null;
    report["videoRateControl"] = Value::Null;
    report["frameRate"] = json!({"num": rate.numerator(), "den": rate.denominator()});
    report["frames"] = json!(0);
    report["audioFrames"] = json!(audio_frames);
    report["loudness"] = loudness
        .as_ref()
        .map_or(Value::Null, LoudnessOutcome::to_json);
    report["stems"] = stems;
    report["decodeDiagnostics"] = Value::Array(decoded.entries());
    Ok(ExportOutcome {
        output_path: request.output_path.clone(),
        report_json: report.to_string(),
    })
}
