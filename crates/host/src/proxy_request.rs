//! Makes a proxy: the original's pictures through an export of one clip, then its sound.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use alpha2_engine::Exporter;
use alpha2_host_media::partial::proxy_names;
use alpha2_host_media::remote::SourceLocation;
use alpha2_host_media::request_watch::beat_request;
use alpha2_host_protocol::requests::{
    GenerateProxyRequest, GenerateProxyResult, MediaLocation, PROXY_RECIPE, ProxyAudio,
    ProxyAudioTrack, proxy_size,
};
use alpha2_media::{Container, PixelLayout, SourceId};
use alpha2_model::VideoStreamShape;
use alpha2_native::{
    CopyError, KeyFrames, NativeAudioCodec, NativeVideoCodec, OutputTarget, PartialOutput,
    ProxyMux, ProxyOriginal, ProxySound, SeekNeed,
};
use alpha2_time::{FrameRate, MediaTime};
use serde_json::{Value, json};

use crate::error::HostPipelineError;
use crate::heartbeat::{RequestSide, request_step};
use crate::host::{Host, PreparedRequest, existing_output, written_path};
use crate::protocol::{HostError, Progress, ProgressPhase, RateRequest, ResolvedFormat};
use crate::request_inputs::RequestInputs;
use crate::request_project::RequestProject;

const ORIGINAL: &str = "original";
const PROJECT_SAMPLE_RATE: u32 = 48_000;

#[derive(Clone, Debug)]
pub struct PacedPictures {
    times: Arc<[MediaTime]>,
    pub key_frames: KeyFrames,
}

impl Host {
    pub(crate) fn pace(&self, exporter: Exporter) -> Result<Exporter, HostPipelineError> {
        match &self.paced {
            Some(paced) => exporter
                .with_frame_times(Arc::clone(&paced.times))
                .map_err(HostPipelineError::from_engine_error),
            None => Ok(exporter),
        }
    }

    pub(crate) fn handle_proxy(
        &mut self,
        request: GenerateProxyRequest,
        progress: &mut dyn FnMut(Progress) -> Result<(), HostError>,
    ) -> Result<Value, HostError> {
        request.check()?;
        let made = self
            .begin_request(crate::memory::MemoryRequest::default(), None)
            .and_then(|()| self.make_proxy(request, progress));
        self.end_export();
        made.map_err(|error| HostError {
            failure: None,
            ..error
        })
    }

    fn make_proxy(
        &mut self,
        request: GenerateProxyRequest,
        progress: &mut dyn FnMut(Progress) -> Result<(), HostError>,
    ) -> Result<Value, HostError> {
        let started = Instant::now();
        let assets = HashMap::from([(ORIGINAL.to_owned(), request.input)]);
        let one_tick = MediaTime::from_ticks(1);
        let prepared = self.prepare_request(
            one_clip((2, 2), one_per_second(), one_tick, (1.0, 1.0))?.document(),
            &RequestInputs {
                assets: &assets,
                proxies: &HashMap::new(),
                frames: &HashMap::new(),
                resources: &HashMap::new(),
                effect_assets: &HashMap::new(),
                font_files: &[],
                remote_content_hash: alpha2_host_protocol::requests::RemoteContentHash::default(),
            },
            crate::protocol::ExportMedia::Original,
            &[proxy_names(&request.output_path)],
        );
        let PreparedRequest { resolved, .. } = match prepared {
            Err(error) if lacks_a_stream(&error) => {
                return Err(self.without_pictures(&assets[ORIGINAL]));
            }
            prepared => prepared?,
        };
        let id =
            SourceId::new(ORIGINAL).map_err(|error| HostError::invalid_input(error.to_string()))?;
        let fingerprint = crate::extract_request::original_fingerprint(&resolved.catalog, &id)
            .ok_or_else(|| HostError::invalid_input("the input has no media"))?;
        let shown = fingerprint
            .streams
            .and_then(|streams| streams.video)
            .ok_or_else(no_video)?;
        if fingerprint
            .color
            .is_some_and(alpha2_media::ColorMetadata::is_hdr)
        {
            return Err(HostError::invalid_input(
                "the input is HDR, and a proxy is SDR: its colors would not be the original's",
            ));
        }
        if resolved.catalog.entry(&id).is_some_and(|entry| entry.alpha) {
            return Err(HostError::invalid_input(
                "the input has transparency, and a proxy is opaque: it would hide the layers below",
            ));
        }
        self.write_proxy(
            &ProxyJob {
                source: &resolved.paths[ORIGINAL],
                sources: &resolved.paths,
                shown,
                output: OutputTarget {
                    path: request.output_path,
                    existing: existing_output(request.overwrite),
                },
                long_edge: request.long_edge,
                keyframe_interval_seconds: request.keyframe_interval_seconds,
                sound: match request.audio {
                    ProxyAudio::CopyOrAac => ProxySound::CopyOrEncode,
                    ProxyAudio::Aac => ProxySound::Encode,
                    ProxyAudio::Discard => ProxySound::Discard,
                },
                started,
            },
            progress,
        )
        .map_err(|error| {
            HostError::from(crate::termination::cancelled_by_request_or_termination(
                error,
            ))
        })
    }

    fn write_proxy(
        &mut self,
        job: &ProxyJob<'_>,
        progress: &mut dyn FnMut(Progress) -> Result<(), HostError>,
    ) -> Result<Value, HostPipelineError> {
        let cancel = crate::termination::export_cancel();
        request_step(RequestSide::Output, "output claim");
        let output = PartialOutput::claim(&job.output, SeekNeed::Required)
            .map_err(HostPipelineError::from_error)?;
        request_step(RequestSide::Input, "original");
        let original = alpha2_native::file_facts(job.source.clone(), false, &cancel)
            .and_then(|facts| ProxyOriginal::read(job.source, &facts, &cancel))
            .map_err(HostPipelineError::from_error)?;
        let size = proxy_size((job.shown.width, job.shown.height), job.long_edge);
        let rate = original.mean_rate();
        let pictures = EncodedPictures {
            path: alpha2_native::picture_output_path(&job.output.path)
                .map_err(HostPipelineError::from_error)?,
        };
        let encoded = self.export_pictures(job, &original, size, rate, &pictures, progress)?;
        let count = encoded["frames"].as_u64().unwrap_or(0);
        progress(Progress::finalizing(count, count))
            .map_err(|error| HostPipelineError::coded(error.code, error.message))?;
        request_step(RequestSide::Output, "proxy file");
        let muxed = {
            let _encode = alpha2_native::watch_encode_calls(beat_request);
            let _decode = alpha2_native::watch_decode_progress(beat_request);
            alpha2_native::mux_proxy(
                &ProxyMux {
                    pictures: &pictures.path,
                    frame_rate: rate,
                    source: job.source,
                    original: &original,
                    sound: job.sound,
                    decode_policy: self.failure.decoding().policy(),
                },
                output,
                &cancel,
            )
        }
        .map_err(|error| match error {
            CopyError::Read(error) => HostPipelineError::from_error(error),
            CopyError::Write(error) => HostPipelineError::from_error(error),
            error => HostPipelineError::from_error(error),
        })?;
        let written = alpha2_native::file_facts(job.output.path.clone(), false, &cancel)
            .map_err(HostPipelineError::from_error)?;
        let performance = &encoded["performance"];
        let result = GenerateProxyResult {
            output: written_path(&job.output.path),
            recipe: PROXY_RECIPE,
            width: size.0,
            height: size.1,
            frame_rate: written.frame_rate,
            duration_ticks: written.end.map(MediaTime::ticks),
            audio_streams: written
                .probe
                .audio_streams()
                .zip(&muxed.audio)
                .map(|(stream, muxed)| ProxyAudioTrack {
                    codec: muxed.codec,
                    sample_rate: stream.sample_rate.unwrap_or(0),
                    channels: stream.channels.unwrap_or(0),
                    copied: muxed.copied,
                })
                .collect(),
            video_encoder: encoded["videoEncoder"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            video_pipeline: encoded["videoPipeline"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            hardware_decode: performance["softwareDecodedFrames"] == 0
                && performance["hardwareDecodedFrames"] != 0,
            hardware_fallback_reason: most_frequent(&performance["hardwareFallbackReasons"]),
            bytes: written.byte_length,
            elapsed_ms: job.started.elapsed().as_secs_f64() * 1_000.0,
        };
        serde_json::to_value(result).map_err(HostPipelineError::from_error)
    }

    fn without_pictures(&self, input: &MediaLocation) -> HostError {
        let source = match input {
            MediaLocation::Path(path) => Some(SourceLocation::from(path)),
            MediaLocation::Url(url) => self
                .remote
                .as_ref()
                .and_then(|remote| remote.open(ORIGINAL, url).ok())
                .map(SourceLocation::Remote),
        };
        source
            .filter(|source| {
                alpha2_native::probe(source)
                    .is_ok_and(|probe| probe.selected_video_stream().is_some())
            })
            .map_or_else(no_video, |source| {
                HostError::new(
                    "CONFORM_FAILED",
                    format!("{}: its picture size cannot be read", source.shown()),
                )
            })
    }

    fn export_pictures(
        &mut self,
        job: &ProxyJob<'_>,
        original: &ProxyOriginal,
        size: (u32, u32),
        rate: FrameRate,
        pictures: &EncodedPictures,
        progress: &mut dyn FnMut(Progress) -> Result<(), HostError>,
    ) -> Result<Value, HostPipelineError> {
        let times = original.picture_times();
        let end = i64::try_from(times.len())
            .ok()
            .and_then(|frames| rate.frame_start(frames))
            .ok_or_else(|| HostPipelineError::new("the input is too long for a proxy"))?;
        let shown_until = times.last().map_or(end, |last| {
            end.max(MediaTime::from_ticks(last.ticks().saturating_add(1)))
        });
        let share = alpha2_eval::contained_picture(
            (job.shown.width, job.shown.height),
            f64::from(size.0) / f64::from(size.1),
        );
        let project = one_clip(
            size,
            rate,
            shown_until,
            (1.0 / f64::from(share.x), 1.0 / f64::from(share.y)),
        )?;
        self.paced = Some(PacedPictures {
            key_frames: key_frames(times, job.keyframe_interval_seconds, rate),
            times: times.into(),
        });
        #[cfg(all(target_os = "linux", feature = "hwencode"))]
        if crate::smaller_export::encodes_smaller(self, size) {
            self.input_policy = crate::config::VideoInputPolicy::CpuReadback;
        }
        self.export(
            project,
            job.sources,
            &HashMap::new(),
            Vec::new(),
            0,
            end.ticks(),
            RateRequest {
                num: rate.numerator(),
                den: rate.denominator(),
            },
            false,
            ResolvedFormat {
                container: Container::Mp4,
                video: NativeVideoCodec::H264,
                audio: NativeAudioCodec::Aac,
                pixels: PixelLayout::YUV420P,
            },
            None,
            crate::protocol::VideoQualityRequest::default(),
            crate::protocol::AudioQualityRequest::default(),
            None,
            OutputTarget::replacing(&pictures.path),
            &mut |reported| match reported.phase {
                ProgressPhase::Frames => progress(reported),
                _ => Ok(()),
            },
        )
    }
}

struct ProxyJob<'a> {
    source: &'a alpha2_host_media::remote::SourceLocation,
    sources: &'a HashMap<String, alpha2_host_media::remote::SourceLocation>,
    shown: VideoStreamShape,
    output: OutputTarget,
    long_edge: u32,
    keyframe_interval_seconds: f64,
    sound: ProxySound,
    started: Instant,
}

struct EncodedPictures {
    path: PathBuf,
}

impl Drop for EncodedPictures {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn one_per_tick() -> FrameRate {
    let ticks = u32::try_from(alpha2_time::TICKS_PER_SECOND).expect("120,000 ticks");
    FrameRate::new(ticks, 1).expect("a tick is a frame long enough")
}

fn no_video() -> HostError {
    HostError::invalid_input("the input has no video to make a proxy of")
}

fn lacks_a_stream(conform_failure: &HostError) -> bool {
    conform_failure
        .details
        .as_ref()
        .and_then(|report| report.pointer("/sources/0/issues")?.as_array())
        .is_some_and(|issues| issues.iter().any(|issue| issue["kind"] == "missing_stream"))
}

fn one_per_second() -> FrameRate {
    FrameRate::new(1, 1).expect("1/1 is a frame rate")
}

fn one_clip(
    (width, height): (u32, u32),
    rate: FrameRate,
    end: MediaTime,
    (scale_x, scale_y): (f64, f64),
) -> Result<RequestProject, HostPipelineError> {
    let shown = json!({ "start": 0, "end": end.ticks() });
    RequestProject::read(
        &json!({
            "schema_version": 1,
            "id": "proxy",
            "name": "proxy",
            "settings": {
                "width": width,
                "height": height,
                "frame_rate": { "num": rate.numerator(), "den": rate.denominator() },
                "sample_rate": PROJECT_SAMPLE_RATE,
            },
            "sources": [{ "id": ORIGINAL, "locator": ORIGINAL, "kind": "video" }],
            "timeline": { "tracks": [{
                "id": "pictures",
                "name": "pictures",
                "kind": "video",
                "clips": [{
                    "id": "pictures",
                    "source_id": ORIGINAL,
                    "timeline_range": shown,
                    "source_range": shown,
                    "visual": { "scale": { "mode": "constant", "value": { "x": scale_x, "y": scale_y } } },
                }],
            }] },
        })
        .to_string(),
    )
}

fn key_frames(times: &[MediaTime], seconds: f64, rate: FrameRate) -> KeyFrames {
    let interval = frames_within(seconds, rate);
    let rounding = 1;
    let longest = i64::from(frames_within(seconds, one_per_tick())) + rounding;
    let mut last = 0;
    let mut keys = vec![0];
    for (next, time) in times.iter().enumerate().skip(2) {
        if time.ticks() - times[last].ticks() > longest {
            last = next - 1;
            keys.push(last);
        }
    }
    let is_regular = keys
        .iter()
        .copied()
        .eq((0..times.len().saturating_sub(1)).step_by(interval as usize));
    KeyFrames {
        interval,
        times: if is_regular {
            [].into()
        } else {
            keys.iter()
                .filter_map(|picture| rate.frame_start(i64::try_from(*picture).ok()?))
                .collect()
        },
    }
}

fn frames_within(seconds: f64, rate: FrameRate) -> u32 {
    let frames = seconds * f64::from(rate.numerator()) / f64::from(rate.denominator());
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to the range of u32"
    )]
    let whole = (frames + 1e-6).floor().clamp(1.0, f64::from(u32::MAX)) as u32;
    whole
}

fn most_frequent(reasons: &Value) -> Option<String> {
    reasons
        .as_object()?
        .iter()
        .max_by_key(|(_, count)| count.as_u64())
        .map(|(reason, _)| reason.clone())
}
