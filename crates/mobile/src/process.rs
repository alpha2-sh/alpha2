//! Runs processor plugins over source or timeline media, writing derived WAV and matte MP4 files.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use alpha2_container::{
    ContainerWriter, Mp4Flavor, Mp4Writer, Packet, TrackId, TrackInfo, TrackKind, VideoCodec,
    VideoTrack, WavShape, derived_wave_layout, float_wave_header,
};
use alpha2_engine::extract::{
    Delivery, Descriptor, ExtractorError, InputFrom, MaskFormat, Need, OutputSpec, PassInfo,
    RequestInput, SessionError, Step,
};
use alpha2_engine::process::ProcessRequest as EngineProcessRequest;
use alpha2_engine::process::{
    MediaSink, OutputSummary, ProcessDriveError, ProcessEmit, ProcessEmitError, ProcessEmitter,
    ProcessSession, Processor, range_start_sample,
};
use alpha2_host_media::encode::{
    EncodePoll, EncodedPacket, PlaneBuffer, VideoEncodeBackend, VideoEncodeConfig, VideoEncoders,
};
use alpha2_host_media::partial::{
    ExistingOutput, OutputTarget, PartialOutput, SeekNeed, TakenNames, claimed_names,
    publish_together,
};
use alpha2_host_media::probe::{ProbeError, sha256};
use alpha2_host_media::video_stream::Submit;
use alpha2_media::{
    BitrateMode, CancelToken, ColorMatrix, ColorMetadata, ColorPrimaries, ColorRange, DynamicRange,
    EncodeError, Orientation, PixelLayout, SpeakerLayout, TransferFunction, VideoRateControl,
};
use alpha2_model::{MediaFingerprint, Project};
use alpha2_render::CpuRenderer;
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND};
use serde_json::{Value, json};

use crate::error::Alpha2Error;
use crate::extract::{MediaInputs, RunSupplier, open_supplier};
use crate::job::Job;
use crate::run_progress::{ProgressReporter, RunProgress};
use crate::session::{Alpha2, PauseGate};

const WAV_WRITE_BUFFER_BYTES: usize = 1 << 20;
const SILENCE_GAP_CHUNK_FRAMES: usize = 4096;

const MATTE_KEYFRAME_INTERVAL: u32 = 15;
const MATTE_QUANTIZER: u32 = 12;
const MATTE_MIN_BITRATE: u64 = 4_000_000;
const MATTE_MAX_BITRATE: u64 = 40_000_000;
const DRAIN_STALL: Duration = Duration::from_secs(10);
const STALL_TURN: Duration = Duration::from_millis(100);

pub(crate) const MATTE_COLOR: ColorMetadata = ColorMetadata {
    primaries: ColorPrimaries::Bt709,
    transfer: TransferFunction::Bt709,
    matrix: ColorMatrix::Bt709,
    range: ColorRange::Full,
    dynamic_range: DynamicRange::Sdr,
};

/// What `Alpha2::process_plugin` runs.
#[derive(Clone, Debug, Default, uniffi::Record)]
pub struct ProcessRequest {
    /// The project document, as JSON.
    pub project_json: String,
    /// The processor run (`input`, optional `params`, optional `processor` and `version`), as JSON.
    pub request_json: String,
    /// Media file paths in the app's sandbox, by source ID.
    pub assets: HashMap<String, String>,
    /// Absolute output file path for each requested output name.
    pub outputs: HashMap<String, String>,
    /// The original source's fingerprint JSON, recorded as `madeBy.input_fingerprint` of a
    /// source input.
    #[uniffi(default = None)]
    pub made_from_json: Option<String>,
    /// The runtime WGSL effects the project's clips name, as [`crate::StillsRequest::effects_json`];
    /// timeline frames draw them.
    #[uniffi(default = None)]
    pub effects_json: Option<String>,
    /// Effect resource files in the app's sandbox, by resource ID; timeline frames draw them.
    #[uniffi(default)]
    pub effect_assets: HashMap<String, String>,
    /// Each image sequence's frame files, by source ID; an empty path where it has a gap.
    /// Timeline frames draw them.
    #[uniffi(default)]
    pub frames: HashMap<String, Vec<String>>,
    /// Files an SVG or Lottie source names outside itself, by source ID and locator. Timeline
    /// frames draw them.
    #[uniffi(default)]
    pub resources: HashMap<String, HashMap<String, String>>,
    /// Replace existing regular files at output paths instead of refusing.
    #[uniffi(default = false)]
    pub overwrite: bool,
}

/// A running processor plugin job.
#[derive(uniffi::Object)]
pub struct ProcessHandle {
    job: Arc<Job<String>>,
    gate: Arc<PauseGate>,
}

#[uniffi::export]
impl ProcessHandle {
    /// Stops the processor run between steps; [`Self::outcome`] then fails with
    /// [`Alpha2Error::Aborted`] and no partial output is left behind.
    pub fn cancel(&self) {
        self.job.cancel_token().cancel();
        self.gate.wake();
    }

    /// Whether the processor run has finished, succeeded or not.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.job.is_finished()
    }

    /// The JSON result (`{ "outputs": ..., "madeBy": ... }`) once the run finishes.
    ///
    /// # Errors
    /// The run's failure (`EXTRACTOR_FAILED`, `INVALID_EMIT`, `ENCODE_ERROR`, ...);
    /// [`Alpha2Error::Aborted`] after [`Self::cancel`]; `PROGRESS_CALLBACK_FAILED` when the
    /// progress callback failed; `INTERNAL` when the thread panicked; [`Alpha2Error::InvalidInput`]
    /// when the outcome was already taken.
    pub async fn outcome(&self) -> Result<String, Alpha2Error> {
        self.job.outcome().await
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct EncodedFileReport {
    pub bytes: u64,
    pub sha256: String,
    pub frames: u64,
}

fn hash_file(path: &Path, cancel: &CancelToken) -> Result<(u64, String), EncodeError> {
    let bytes = std::fs::metadata(path)
        .map_err(|error| EncodeError::Output(error.to_string()))?
        .len();
    let digest = sha256(path, cancel).map_err(|error| match error {
        ProbeError::Cancelled => EncodeError::Cancelled,
        other => EncodeError::Output(other.to_string()),
    })?;
    Ok((bytes, digest))
}

pub(crate) struct FloatWavSink {
    writer: Option<BufWriter<File>>,
    partial: PartialOutput,
    sample_rate: u32,
    channels: u16,
    channel_mask: Option<u32>,
    plane_order: Vec<usize>,
    origin_sample: i64,
    next_sample: Option<i64>,
    frames_written: u64,
    data_bytes: u32,
    interleaved: Vec<u8>,
    complete: bool,
}

impl FloatWavSink {
    pub(crate) fn create(
        path: impl Into<OutputTarget>,
        sample_rate: u32,
        speakers: &SpeakerLayout,
        origin_sample: i64,
    ) -> Result<Self, EncodeError> {
        if !alpha2_model::SAMPLE_RATE_RANGE.contains(&sample_rate) {
            return Err(EncodeError::Adapter(format!(
                "sample rate {sample_rate} is out of range"
            )));
        }
        let channels = u16::try_from(speakers.channels()).unwrap_or(u16::MAX);
        let (channel_mask, plane_order) = derived_wave_layout(speakers);
        if origin_sample < 0 {
            return Err(EncodeError::InvalidTimestamp);
        }
        let target = path.into();
        let partial = PartialOutput::claim(&target, SeekNeed::Required)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(partial.write_path())
            .map_err(|error| EncodeError::Output(error.to_string()))?;
        let mut writer = BufWriter::with_capacity(WAV_WRITE_BUFFER_BYTES, file);
        let header = float_wave_header(sample_rate, channels, channel_mask, 0);
        writer
            .write_all(&header)
            .map_err(|error| EncodeError::Output(error.to_string()))?;
        Ok(Self {
            writer: Some(writer),
            partial,
            sample_rate,
            channels,
            channel_mask,
            plane_order,
            origin_sample,
            next_sample: None,
            frames_written: 0,
            data_bytes: 0,
            interleaved: Vec::new(),
            complete: false,
        })
    }

    pub(crate) fn write_block(
        &mut self,
        start_sample: i64,
        frames: u32,
        rate: u32,
        channels: u32,
        samples: &[f32],
        cancel: &CancelToken,
    ) -> Result<(), EncodeError> {
        if cancel.is_cancelled() {
            let _ = self.abort();
            return Err(EncodeError::Cancelled);
        }
        if rate != self.sample_rate || channels != u32::from(self.channels) {
            return Err(EncodeError::Adapter(
                "audio block sample rate or channel count changed".into(),
            ));
        }
        if start_sample < self.origin_sample {
            return Err(EncodeError::InvalidTimestamp);
        }
        let frame_count = frames as usize;
        let channel_count = usize::from(self.channels);
        let expected_samples = frame_count
            .checked_mul(channel_count)
            .ok_or_else(|| EncodeError::Adapter("audio block length overflows".into()))?;
        if samples.len() != expected_samples {
            return Err(EncodeError::Adapter(format!(
                "audio block has {} samples, expected {expected_samples}",
                samples.len()
            )));
        }
        if samples.iter().any(|sample| !sample.is_finite()) {
            return Err(EncodeError::Adapter(
                "audio block holds non-finite sample".into(),
            ));
        }
        if self
            .next_sample
            .is_some_and(|previous_end| start_sample < previous_end)
        {
            return Err(EncodeError::InvalidTimestamp);
        }
        let end_sample = start_sample
            .checked_add(i64::from(frames))
            .ok_or(EncodeError::InvalidTimestamp)?;
        if frames == 0 {
            return Ok(());
        }
        let target_offset = u64::try_from(start_sample - self.origin_sample)
            .map_err(|_| EncodeError::InvalidTimestamp)?;
        let gap_frames = target_offset.saturating_sub(self.frames_written);
        let added_frames = gap_frames
            .checked_add(u64::from(frames))
            .ok_or_else(|| EncodeError::Adapter("audio exceeds the 4 GiB RIFF WAV limit".into()))?;
        let new_data_bytes = WavShape {
            sample_rate: self.sample_rate,
            channels: self.channels,
            bytes_per_sample: 4,
            extensible: self.channel_mask.is_some(),
        }
        .data_bytes(self.frames_written.saturating_add(added_frames))
        .map_err(|error| EncodeError::Adapter(error.to_string()))?;
        let added_bytes = new_data_bytes - self.data_bytes;

        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| EncodeError::Adapter("the WAV output is already closed".into()))?;
        if gap_frames > 0 {
            let chunk_bytes = SILENCE_GAP_CHUNK_FRAMES * channel_count * 4;
            let zeros = vec![0_u8; chunk_bytes];
            let mut remaining = gap_frames;
            while remaining > 0 {
                if cancel.is_cancelled() {
                    let _ = self.abort();
                    return Err(EncodeError::Cancelled);
                }
                let take = usize::try_from(remaining)
                    .unwrap_or(SILENCE_GAP_CHUNK_FRAMES)
                    .min(SILENCE_GAP_CHUNK_FRAMES);
                writer
                    .write_all(&zeros[..take * channel_count * 4])
                    .map_err(|error| EncodeError::Output(error.to_string()))?;
                remaining -= take as u64;
            }
        }
        let block_bytes = frame_count * channel_count * 4;
        self.interleaved.clear();
        self.interleaved.reserve(block_bytes);
        for frame in 0..frame_count {
            for plane in &self.plane_order {
                let sample = samples[plane * frame_count + frame];
                self.interleaved.extend_from_slice(&sample.to_le_bytes());
            }
        }
        writer
            .write_all(&self.interleaved)
            .map_err(|error| EncodeError::Output(error.to_string()))?;
        self.frames_written = target_offset + u64::from(frames);
        self.data_bytes = new_data_bytes;
        self.next_sample = Some(end_sample);
        self.partial.wrote(u64::from(added_bytes))
    }

    pub(crate) fn seal_report(
        &mut self,
        cancel: &CancelToken,
    ) -> Result<EncodedFileReport, EncodeError> {
        if cancel.is_cancelled() {
            let _ = self.abort();
            return Err(EncodeError::Cancelled);
        }
        let mut writer = self
            .writer
            .take()
            .ok_or_else(|| EncodeError::Adapter("the WAV output is already finished".into()))?;
        writer
            .seek(SeekFrom::Start(0))
            .map_err(|error| EncodeError::Output(error.to_string()))?;
        let header = float_wave_header(
            self.sample_rate,
            self.channels,
            self.channel_mask,
            self.data_bytes,
        );
        writer
            .write_all(&header)
            .map_err(|error| EncodeError::Output(error.to_string()))?;
        writer
            .flush()
            .map_err(|error| EncodeError::Output(error.to_string()))?;
        drop(writer);

        let (bytes, sha256) = hash_file(self.partial.write_path(), cancel)
            .map_err(|error| self.partial.explain(error))?;
        debug_assert_eq!(bytes, header.len() as u64 + u64::from(self.data_bytes));
        Ok(EncodedFileReport {
            bytes,
            sha256,
            frames: self.frames_written,
        })
    }

    #[cfg(test)]
    pub(crate) fn finish(
        &mut self,
        cancel: &CancelToken,
    ) -> Result<EncodedFileReport, EncodeError> {
        let report = self.seal_report(cancel)?;
        self.partial.finish(cancel)?;
        self.complete = true;
        Ok(report)
    }

    pub(crate) fn abort(&mut self) -> Result<(), EncodeError> {
        drop(self.writer.take());
        self.partial.discard()
    }
}

impl Drop for FloatWavSink {
    fn drop(&mut self) {
        if !self.complete {
            drop(self.writer.take());
            let _ = self.partial.discard();
        }
    }
}

pub(crate) fn matte_video_encode_config(
    width: u32,
    height: u32,
    frame_rate: FrameRate,
    software: bool,
) -> VideoEncodeConfig {
    let pixels_per_second = u64::from(width)
        .saturating_mul(u64::from(height))
        .saturating_mul(u64::from(frame_rate.numerator().max(1)))
        / u64::from(frame_rate.denominator().max(1));
    let bitrate = pixels_per_second
        .saturating_mul(2)
        .clamp(MATTE_MIN_BITRATE, MATTE_MAX_BITRATE);
    VideoEncodeConfig {
        codec: alpha2_media::VideoCodec::H264,
        width,
        height,
        frame_rate,
        layout: PixelLayout::YUV420P,
        rate: VideoRateControl {
            mode: BitrateMode::Variable,
            bitrate,
            quantizer: Some(MATTE_QUANTIZER),
        },
        color: MATTE_COLOR,
        keyframe_interval: MATTE_KEYFRAME_INTERVAL,
        software,
    }
}

struct DrainStall {
    last: Instant,
    stalled: Duration,
    limit: Duration,
}

impl DrainStall {
    fn new(limit: Duration) -> Self {
        Self {
            last: Instant::now(),
            stalled: Duration::ZERO,
            limit,
        }
    }

    fn turn(&mut self, progressed: bool) -> bool {
        let now = Instant::now();
        let spent = now.saturating_duration_since(self.last).min(STALL_TURN);
        self.last = now;
        self.stalled = if progressed {
            Duration::ZERO
        } else {
            self.stalled + spent
        };
        self.stalled >= self.limit
    }
}

pub(crate) struct MobileMatteSink {
    writer: Option<Mp4Writer>,
    partial: PartialOutput,
    encoder: Box<dyn VideoEncodeBackend>,
    config: VideoEncodeConfig,
    width: usize,
    height: usize,
    chroma_width: u32,
    chroma_height: u32,
    neutral_chroma: Vec<u8>,
    track: Option<TrackId>,
    queued: VecDeque<EncodedPacket>,
    pending_packet: Option<EncodedPacket>,
    received: u64,
    last_pts: Option<i64>,
    frames_written: u64,
    complete: bool,
}

impl MobileMatteSink {
    pub(crate) fn create(
        path: impl Into<OutputTarget>,
        width: u32,
        height: u32,
        frame_rate: FrameRate,
        encoders: &dyn VideoEncoders,
    ) -> Result<Self, EncodeError> {
        if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(EncodeError::Adapter(format!(
                "a {width}x{height} matte output is refused: 4:2:0 video needs an even, non-zero \
                 width and height"
            )));
        }
        if !alpha2_media::frame_size_supported(width, height) {
            return Err(EncodeError::Adapter(format!(
                "a {width}x{height} matte output exceeds the maximum supported frame size"
            )));
        }
        let target = path.into();
        let partial = PartialOutput::claim(&target, SeekNeed::Required)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(partial.write_path())
            .map_err(|error| EncodeError::Output(error.to_string()))?;
        let config = matte_video_encode_config(width, height, frame_rate, false);
        let encoder = encoders.open(&config)?;
        let writer = Mp4Writer::create(file, Mp4Flavor::Mp4);
        let chroma_width = width / 2;
        let chroma_height = height / 2;
        let neutral_chroma = vec![128_u8; (chroma_width as usize) * (chroma_height as usize)];
        Ok(Self {
            writer: Some(writer),
            partial,
            encoder,
            config,
            width: width as usize,
            height: height as usize,
            chroma_width,
            chroma_height,
            neutral_chroma,
            track: None,
            queued: VecDeque::new(),
            pending_packet: None,
            received: 0,
            last_pts: None,
            frames_written: 0,
            complete: false,
        })
    }

    pub(crate) fn write_luma8(
        &mut self,
        pts: MediaTime,
        luma: &[u8],
        cancel: &CancelToken,
    ) -> Result<(), EncodeError> {
        if cancel.is_cancelled() {
            let _ = self.abort();
            return Err(EncodeError::Cancelled);
        }
        let expected = self
            .width
            .checked_mul(self.height)
            .ok_or_else(|| EncodeError::Adapter("matte dimensions overflow".into()))?;
        if luma.len() != expected {
            return Err(EncodeError::Adapter(format!(
                "matte frame has {} bytes, expected {expected}",
                luma.len()
            )));
        }
        let timescale = i128::from(self.encoder.timescale().max(1));
        let ticks = i128::from(pts.ticks());
        let scaled =
            (ticks * timescale + i128::from(TICKS_PER_SECOND) / 2) / i128::from(TICKS_PER_SECOND);
        let pts_units = i64::try_from(scaled).map_err(|_| EncodeError::InvalidTimestamp)?;
        if self.last_pts.is_some_and(|previous| pts_units <= previous) {
            return Err(EncodeError::InvalidTimestamp);
        }
        let planes = [
            PlaneBuffer {
                bytes: luma.to_vec(),
                stride: self.width,
                width: self.config.width,
                height: self.config.height,
            },
            PlaneBuffer {
                bytes: self.neutral_chroma.clone(),
                stride: self.chroma_width as usize,
                width: self.chroma_width,
                height: self.chroma_height,
            },
            PlaneBuffer {
                bytes: self.neutral_chroma.clone(),
                stride: self.chroma_width as usize,
                width: self.chroma_width,
                height: self.chroma_height,
            },
        ];
        let keyframe = self
            .frames_written
            .is_multiple_of(u64::from(MATTE_KEYFRAME_INTERVAL));
        let mut stall = DrainStall::new(DRAIN_STALL);
        loop {
            if cancel.is_cancelled() {
                let _ = self.abort();
                return Err(EncodeError::Cancelled);
            }
            match self.encoder.submit(pts_units, &planes, keyframe)? {
                Submit::Accepted => break,
                Submit::Busy => {
                    let received = self.received;
                    let _ = self.drain(true)?;
                    if stall.turn(self.received != received) {
                        return Err(EncodeError::Adapter(format!(
                            "the matte video encoder accepted no frame for {} s",
                            DRAIN_STALL.as_secs_f64()
                        )));
                    }
                }
            }
        }
        self.last_pts = Some(pts_units);
        self.frames_written = self.frames_written.saturating_add(1);
        let _ = self.drain(false)?;
        Ok(())
    }

    pub(crate) const fn codec_name(&self) -> &'static str {
        self.config.codec.as_str()
    }

    pub(crate) fn seal_report(
        &mut self,
        cancel: &CancelToken,
    ) -> Result<EncodedFileReport, EncodeError> {
        if cancel.is_cancelled() {
            let _ = self.abort();
            return Err(EncodeError::Cancelled);
        }
        if self.frames_written == 0 {
            let _ = self.abort();
            return Err(EncodeError::Adapter(
                "matte video sink received no frames".into(),
            ));
        }
        self.encoder.finish_input()?;
        let mut stall = DrainStall::new(DRAIN_STALL);
        loop {
            if cancel.is_cancelled() {
                let _ = self.abort();
                return Err(EncodeError::Cancelled);
            }
            let received = self.received;
            if self.drain(true)? {
                break;
            }
            if stall.turn(self.received != received) {
                return Err(EncodeError::Adapter(format!(
                    "the matte video encoder gave no packet for {} s while draining",
                    DRAIN_STALL.as_secs_f64()
                )));
            }
        }
        self.flush_packets(true)?;
        if self.track.is_none() {
            return Err(EncodeError::Adapter(
                "the matte video encoder published no configuration".into(),
            ));
        }
        let writer = self
            .writer
            .take()
            .ok_or_else(|| EncodeError::Adapter("the matte output is already finished".into()))?;
        Box::new(writer).finish().map_err(EncodeError::from)?;
        let (bytes, sha256) = hash_file(self.partial.write_path(), cancel)
            .map_err(|error| self.partial.explain(error))?;
        Ok(EncodedFileReport {
            bytes,
            sha256,
            frames: self.frames_written,
        })
    }

    #[cfg(test)]
    pub(crate) fn finish(
        &mut self,
        cancel: &CancelToken,
    ) -> Result<EncodedFileReport, EncodeError> {
        let report = self.seal_report(cancel)?;
        self.partial.finish(cancel)?;
        self.complete = true;
        Ok(report)
    }

    pub(crate) fn abort(&mut self) -> Result<(), EncodeError> {
        drop(self.writer.take());
        self.partial.discard()
    }

    fn nominal_frame_duration(&self) -> i64 {
        let duration = i64::from(self.config.frame_rate.denominator())
            * i64::from(self.encoder.timescale())
            / i64::from(self.config.frame_rate.numerator().max(1));
        duration.max(1)
    }

    fn drain(&mut self, wait: bool) -> Result<bool, EncodeError> {
        let mut drained = false;
        loop {
            match self.encoder.receive(wait)? {
                EncodePoll::Packet(packet) => {
                    self.received += 1;
                    self.queued.push_back(packet);
                }
                EncodePoll::Pending => break,
                EncodePoll::Drained => {
                    drained = true;
                    break;
                }
            }
        }
        self.flush_packets(false)?;
        Ok(drained)
    }

    fn flush_packets(&mut self, finishing: bool) -> Result<(), EncodeError> {
        if self.track.is_none() {
            let Some(private) = self.encoder.codec_private() else {
                return Ok(());
            };
            let track = TrackInfo {
                id: TrackId(0),
                kind: TrackKind::Video,
                timescale: self.encoder.timescale(),
                duration: None,
                language: None,
                title: None,
                default: true,
                enabled: true,
                video: Some(VideoTrack {
                    codec: VideoCodec::H264,
                    codec_private: private,
                    in_band_parameter_sets: false,
                    width: self.config.width,
                    height: self.config.height,
                    orientation: Orientation::default(),
                    sample_aspect_ratio: None,
                    color: Some(self.config.color),
                    coded_color: None,
                    bit_depth: None,
                    crop: alpha2_media::ContainerCrop::default(),
                    frame_rate: Some(self.config.frame_rate),
                    alpha: false,
                    reorder_depth: None,
                    largest_packet: None,
                }),
                audio: None,
            };
            let writer = self
                .writer
                .as_mut()
                .ok_or_else(|| EncodeError::Adapter("the matte output is already closed".into()))?;
            self.track = Some(writer.add_track(&track)?);
        }
        let Some(track) = self.track else {
            return Ok(());
        };
        while let Some(next) = self.queued.pop_front() {
            if let Some(previous) = self.pending_packet.replace(next) {
                let next_pts = self.pending_packet.as_ref().map_or(previous.pts, |p| p.pts);
                let duration = (next_pts - previous.pts).max(1);
                let written = u64::try_from(previous.data.len()).unwrap_or(0);
                let writer = self.writer.as_mut().ok_or_else(|| {
                    EncodeError::Adapter("the matte output is already closed".into())
                })?;
                writer.write(Packet {
                    track,
                    pts: previous.pts,
                    dts: previous.dts,
                    duration,
                    keyframe: previous.keyframe,
                    data: previous.data,
                    discard: (0, 0),
                    hidden: false,
                    description: 0,
                })?;
                self.partial.wrote(written)?;
            }
        }
        if finishing && let Some(last) = self.pending_packet.take() {
            let duration = self.nominal_frame_duration();
            let written = u64::try_from(last.data.len()).unwrap_or(0);
            let writer = self
                .writer
                .as_mut()
                .ok_or_else(|| EncodeError::Adapter("the matte output is already closed".into()))?;
            writer.write(Packet {
                track,
                pts: last.pts,
                dts: last.dts,
                duration,
                keyframe: last.keyframe,
                data: last.data,
                discard: (0, 0),
                hidden: false,
                description: 0,
            })?;
            self.partial.wrote(written)?;
        }
        Ok(())
    }
}

impl Drop for MobileMatteSink {
    fn drop(&mut self) {
        if !self.complete {
            drop(self.writer.take());
            let _ = self.partial.discard();
        }
    }
}

const fn existing_output(overwrite: bool) -> ExistingOutput {
    if overwrite {
        ExistingOutput::Replace
    } else {
        ExistingOutput::Refuse
    }
}

fn session_finish_error(error: SessionError) -> Alpha2Error {
    match error {
        SessionError::EmptyOutput(_) => Alpha2Error::Failed {
            details: None,
            code: "EXTRACTOR_FAILED".into(),
            reason: error.to_string(),
        },
        other => Alpha2Error::Failed {
            details: None,
            code: "INVALID_EMIT".into(),
            reason: other.to_string(),
        },
    }
}

fn after_published(mut error: Alpha2Error, published: &[PathBuf]) -> Alpha2Error {
    if published.is_empty() {
        return error;
    }
    let listed = published
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    match &mut error {
        Alpha2Error::OutputPublishFailed { reason, .. }
        | Alpha2Error::Failed { reason, .. }
        | Alpha2Error::Unsupported { reason }
        | Alpha2Error::EncodersRefused { reason, .. }
        | Alpha2Error::GpuInitFailed { reason }
        | Alpha2Error::ConformFailed { reason, .. }
        | Alpha2Error::EditRefused { reason, .. } => {
            let _ = write!(reason, "; already in place: {listed}");
        }
        Alpha2Error::InvalidInput { problems } => {
            problems.push(format!("already in place: {listed}"));
        }
        Alpha2Error::Aborted => {}
    }
    error
}

enum OutputSinkState {
    Audio {
        path: PathBuf,
        range_start: MediaTime,
        sink: Option<Box<FloatWavSink>>,
        sample_rate: Option<u32>,
        channels: Option<u32>,
    },
    VideoMatte {
        path: PathBuf,
        frame_rate: FrameRate,
        range_start: i64,
        sink: Option<Box<MobileMatteSink>>,
        width: Option<u32>,
        height: Option<u32>,
    },
}

enum SealedSink {
    Audio {
        path: PathBuf,
        sink: Box<FloatWavSink>,
        report: EncodedFileReport,
        sample_rate: u32,
        channels: u32,
    },
    VideoMatte {
        path: PathBuf,
        sink: Box<MobileMatteSink>,
        report: EncodedFileReport,
        width: u32,
        height: u32,
    },
}

impl SealedSink {
    fn abort(&mut self) {
        match self {
            Self::Audio { sink, .. } => {
                let _ = sink.abort();
            }
            Self::VideoMatte { sink, .. } => {
                let _ = sink.abort();
            }
        }
    }

    const fn partial(&mut self) -> &mut PartialOutput {
        match self {
            Self::Audio { sink, .. } => &mut sink.partial,
            Self::VideoMatte { sink, .. } => &mut sink.partial,
        }
    }

    fn into_report(mut self) -> Value {
        match &mut self {
            Self::Audio {
                path,
                sink,
                report,
                sample_rate,
                channels,
            } => {
                sink.complete = true;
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
                sink.complete = true;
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
    ) -> Result<serde_json::Map<String, Value>, Alpha2Error> {
        if self.cancel.is_cancelled() {
            self.abort_all();
            return Err(Alpha2Error::Aborted);
        }
        let mut outputs = self
            .sealed
            .iter_mut()
            .map(|(_, sink)| sink.partial())
            .collect::<Vec<_>>();
        publish_together(&mut outputs, self.cancel).map_err(|stopped| {
            after_published(Alpha2Error::from(stopped.error), &stopped.in_place)
        })?;
        let results = self
            .sealed
            .into_iter()
            .map(|(name, sink)| (name, sink.into_report()))
            .collect::<serde_json::Map<_, _>>();
        if results.len() != summaries.len() {
            return Err(Alpha2Error::Failed {
                details: None,
                code: "INTERNAL".into(),
                reason: "published outputs did not match session summary".into(),
            });
        }
        Ok(results)
    }
}

fn abort_state(state: &mut OutputSinkState) {
    match state {
        OutputSinkState::Audio { sink, .. } => {
            if let Some(mut sink) = sink.take() {
                let _ = sink.abort();
            }
        }
        OutputSinkState::VideoMatte { sink, .. } => {
            if let Some(mut sink) = sink.take() {
                let _ = sink.abort();
            }
        }
    }
}

struct MobileMediaSinks<'a> {
    outputs: BTreeMap<String, OutputSinkState>,
    existing: ExistingOutput,
    video_encoders: Option<Arc<dyn VideoEncoders>>,
    cancel: &'a CancelToken,
    last_error: Option<Alpha2Error>,
}

impl<'a> MobileMediaSinks<'a> {
    fn new(
        descriptor: &Descriptor,
        requested: &BTreeMap<String, PathBuf>,
        frame_rate: FrameRate,
        range_start: MediaTime,
        existing: ExistingOutput,
        video_encoders: Option<Arc<dyn VideoEncoders>>,
        cancel: &'a CancelToken,
    ) -> Result<Self, Alpha2Error> {
        let mut outputs = BTreeMap::new();
        for (name, path) in requested {
            let spec = descriptor
                .outputs
                .iter()
                .find(|output| output.name() == name)
                .ok_or_else(|| Alpha2Error::invalid(format!("undeclared output {name}")))?;
            let state = match spec {
                OutputSpec::Audio { .. } => OutputSinkState::Audio {
                    path: path.clone(),
                    range_start,
                    sink: None,
                    sample_rate: None,
                    channels: None,
                },
                OutputSpec::VideoMatte { .. } => OutputSinkState::VideoMatte {
                    path: path.clone(),
                    frame_rate,
                    range_start: range_start.ticks(),
                    sink: None,
                    width: None,
                    height: None,
                },
                OutputSpec::Data(_) => {
                    return Err(Alpha2Error::invalid(format!(
                        "output {name} is not a derived media output"
                    )));
                }
            };
            outputs.insert(name.clone(), state);
        }
        Ok(Self {
            outputs,
            existing,
            video_encoders,
            cancel,
            last_error: None,
        })
    }

    fn take_error(&mut self, fallback: String) -> Alpha2Error {
        self.last_error.take().unwrap_or(Alpha2Error::Failed {
            details: None,
            code: "ENCODE_ERROR".into(),
            reason: fallback,
        })
    }

    fn abort_all(&mut self) {
        for state in self.outputs.values_mut() {
            abort_state(state);
        }
    }

    fn seal_all(mut self) -> Result<SealedSinks<'a>, Alpha2Error> {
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
                    .map_err(Alpha2Error::from)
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
                    .map_err(Alpha2Error::from)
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

impl MediaSink for MobileMediaSinks<'_> {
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
            existing,
            cancel,
            last_error,
            ..
        } = self;
        let mut stash = |error: Alpha2Error| {
            let message = error.to_string();
            *last_error = Some(error);
            message
        };
        let Some(OutputSinkState::Audio {
            path,
            range_start,
            sink,
            sample_rate,
            channels: stored_channels,
        }) = outputs.get_mut(output)
        else {
            return Err(format!("unknown audio output {output}"));
        };
        let channels = u32::try_from(speakers.channels()).unwrap_or(u32::MAX);
        let wav_sink = if let Some(existing_sink) = sink {
            existing_sink
        } else {
            let origin = range_start_sample(*range_start, rate);
            let created = FloatWavSink::create(
                OutputTarget {
                    path: path.clone(),
                    existing: *existing,
                },
                rate,
                speakers,
                origin,
            )
            .map_err(|error| stash(Alpha2Error::from(error)))?;
            *sample_rate = Some(rate);
            *stored_channels = Some(channels);
            sink.insert(Box::new(created))
        };
        wav_sink
            .write_block(start_sample, frames, rate, channels, samples, cancel)
            .map_err(|error| stash(Alpha2Error::from(error)))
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
            existing,
            video_encoders,
            cancel,
            last_error,
        } = self;
        let mut stash = |error: Alpha2Error| {
            let message = error.to_string();
            *last_error = Some(error);
            message
        };
        let Some(OutputSinkState::VideoMatte {
            path,
            frame_rate,
            range_start,
            sink,
            width: stored_width,
            height: stored_height,
        }) = outputs.get_mut(output)
        else {
            return Err(format!("unknown video_matte output {output}"));
        };
        let matte_sink = if let Some(existing_sink) = sink {
            existing_sink
        } else {
            let Some(encoders) = video_encoders.as_deref() else {
                return Err(stash(Alpha2Error::Unsupported {
                    reason: "this build has no video encoders".into(),
                }));
            };
            let created = MobileMatteSink::create(
                OutputTarget {
                    path: path.clone(),
                    existing: *existing,
                },
                width,
                height,
                *frame_rate,
                encoders,
            )
            .map_err(|error| stash(Alpha2Error::from(error)))?;
            *stored_width = Some(width);
            *stored_height = Some(height);
            sink.insert(Box::new(created))
        };
        let pts = MediaTime(time.ticks().saturating_sub(*range_start).max(0));
        matte_sink
            .write_luma8(pts, data, cancel)
            .map_err(|error| stash(Alpha2Error::from(error)))
    }
}

#[derive(Debug)]
struct ProcessRunJson {
    processor: Option<String>,
    version: Option<u32>,
    params: serde_json::Map<String, Value>,
    input: RequestInput,
}

impl ProcessRunJson {
    fn parse(text: &str) -> Result<Self, Alpha2Error> {
        let value: Value = serde_json::from_str(text)
            .map_err(|error| Alpha2Error::invalid(format!("invalid request: {error}")))?;
        let Value::Object(mut object) = value else {
            return Err(Alpha2Error::invalid(
                "invalid request: expected a JSON object",
            ));
        };
        let processor = match object.remove("processor") {
            None | Some(Value::Null) => None,
            Some(Value::String(id)) => Some(id),
            Some(_) => {
                return Err(Alpha2Error::invalid(
                    "invalid request: processor must be a string",
                ));
            }
        };
        let version = match object.remove("version") {
            None | Some(Value::Null) => None,
            Some(value) => Some(serde_json::from_value(value).map_err(|error| {
                Alpha2Error::invalid(format!("invalid request: version: {error}"))
            })?),
        };
        let params = match object.remove("params") {
            None | Some(Value::Null) => serde_json::Map::new(),
            Some(Value::Object(map)) => map,
            Some(_) => {
                return Err(Alpha2Error::invalid(
                    "invalid request: params must be an object",
                ));
            }
        };
        let input_value = object
            .remove("input")
            .ok_or_else(|| Alpha2Error::invalid("invalid request: missing field `input`"))?;
        let input: RequestInput = serde_json::from_value(input_value)
            .map_err(|error| Alpha2Error::invalid(format!("invalid request: input: {error}")))?;
        if let Some(unknown) = object.keys().next() {
            return Err(Alpha2Error::invalid(format!(
                "invalid request: unknown field `{unknown}`"
            )));
        }
        Ok(Self {
            processor,
            version,
            params,
            input,
        })
    }
}

fn validate_outputs(
    outputs: &HashMap<String, String>,
) -> Result<BTreeMap<String, PathBuf>, Alpha2Error> {
    if outputs.is_empty() {
        return Err(Alpha2Error::invalid(
            "a process_plugin request needs at least one entry in outputs",
        ));
    }
    let mut resolved = BTreeMap::new();
    let mut taken = TakenNames::default();
    for (name, raw_path) in outputs {
        if name.is_empty() {
            return Err(Alpha2Error::invalid("outputs names must not be empty"));
        }
        let path = PathBuf::from(raw_path);
        if raw_path.is_empty() || !path.is_absolute() {
            return Err(Alpha2Error::invalid(format!(
                "outputs.{name} must be a non-empty absolute path"
            )));
        }
        taken.take(&claimed_names(&path)).map_err(|shared| {
            Alpha2Error::invalid(format!(
                "outputs.{name} targets the same path as another output: {shared}"
            ))
        })?;
        resolved.insert(name.clone(), path);
    }
    Ok(resolved)
}

fn too_large(error: &SessionError) -> Alpha2Error {
    Alpha2Error::Failed {
        details: None,
        code: "RESOURCE_LIMIT".into(),
        reason: error.to_string(),
    }
}

fn emit_into(
    session: &mut ProcessSession,
    emits: &[ProcessEmit],
    sinks: &mut MobileMediaSinks<'_>,
) -> Result<(), Alpha2Error> {
    session.emit(emits, sinks).map_err(|error| match error {
        ProcessEmitError::Session(error @ SessionError::OutputTooLarge { .. }) => too_large(&error),
        ProcessEmitError::Session(SessionError::InvalidEmit { index, reason }) => {
            Alpha2Error::Failed {
                details: None,
                code: "INVALID_EMIT".into(),
                reason: format!("emit {index} is invalid: {reason}"),
            }
        }
        ProcessEmitError::Session(other) => Alpha2Error::Failed {
            details: None,
            code: "INVALID_EMIT".into(),
            reason: other.to_string(),
        },
        ProcessEmitError::Sink(message) => sinks.take_error(message),
    })
}

fn processor_error(error: ExtractorError) -> Alpha2Error {
    if error.code == Some("CANCELLED") {
        return Alpha2Error::Aborted;
    }
    Alpha2Error::Failed {
        details: error
            .details
            .map(|details| Value::Object(details).to_string()),
        code: error.code.unwrap_or("EXTRACTOR_FAILED").into(),
        reason: error.message,
    }
}

fn run_processor(
    mut session: ProcessSession,
    supplier: &mut dyn RunSupplier,
    processor: &mut dyn Processor,
    sinks: &mut MobileMediaSinks<'_>,
    progress: &ProgressReporter,
    gate: &PauseGate,
    cancel: &CancelToken,
) -> Result<ProcessSession, Alpha2Error> {
    let internal = |error: SessionError| Alpha2Error::Failed {
        details: None,
        code: "INTERNAL".into(),
        reason: error.to_string(),
    };
    progress.report(session.stage(), session.progress(), cancel);
    if cancel.is_cancelled() {
        return Err(Alpha2Error::Aborted);
    }
    processor
        .begin(&session.context())
        .map_err(processor_error)?;
    loop {
        gate.wait(cancel);
        if cancel.is_cancelled() {
            return Err(Alpha2Error::Aborted);
        }
        match session.next() {
            Step::Need(need) => match &need {
                Need::SourceFrame { .. } | Need::TimelineFrame { .. } => {
                    alpha2_engine::process::supply_frame(&mut session, &need, processor, supplier)
                        .map_err(|error| {
                            if cancel.is_cancelled() {
                                return Alpha2Error::Aborted;
                            }
                            match error {
                                ProcessDriveError::Supplier(message) => {
                                    supplier.take_error(message)
                                }
                                ProcessDriveError::Session(error) => internal(error),
                                other => Alpha2Error::Failed {
                                    details: None,
                                    code: "INTERNAL".into(),
                                    reason: other.to_string(),
                                },
                            }
                        })?;
                }
                Need::SourceAudio { .. } | Need::TimelineAudio { .. } => {
                    let block = supplier.audio(&need).map_err(|message| {
                        if cancel.is_cancelled() {
                            Alpha2Error::Aborted
                        } else {
                            supplier.take_error(message)
                        }
                    })?;
                    session.supply_audio(block).map_err(|error| match error {
                        SessionError::OutputTooLarge { .. } => too_large(&error),
                        other => internal(other),
                    })?;
                }
            },
            Step::PassBoundary { pass, direction } => {
                progress.report(session.stage(), session.progress(), cancel);
                if cancel.is_cancelled() {
                    return Err(Alpha2Error::Aborted);
                }
                processor
                    .pass(&PassInfo { pass, direction })
                    .map_err(processor_error)?;
            }
            Step::Deliver(delivery) => {
                let mut emitter = ProcessEmitter::default();
                match &delivery {
                    Delivery::Video(frame) => processor.video(frame, &mut emitter),
                    Delivery::Audio(block) => processor.audio(block, &mut emitter),
                }
                .map_err(processor_error)?;
                if let Err(error) = emit_into(&mut session, emitter.emits(), sinks) {
                    processor.discard();
                    return Err(error);
                }
                progress.report(session.stage(), session.progress(), cancel);
            }
            Step::Done => break,
        }
    }
    progress.report(session.stage(), session.progress(), cancel);
    if cancel.is_cancelled() {
        return Err(Alpha2Error::Aborted);
    }
    let mut emitter = ProcessEmitter::default();
    processor.end(&mut emitter).map_err(processor_error)?;
    if let Err(error) = emit_into(&mut session, emitter.emits(), sinks) {
        processor.discard();
        return Err(error);
    }
    Ok(session)
}

struct ProcessExecution<'a> {
    session: &'a Alpha2,
    request: &'a ProcessRequest,
    plugin: &'a crate::plugin::Plugin,
    run: ProcessRunJson,
    outputs: &'a BTreeMap<String, PathBuf>,
    made_from: Option<MediaFingerprint>,
    reporter: &'a ProgressReporter,
    gate: &'a PauseGate,
    cancel: &'a CancelToken,
}

fn finish_process_run(
    mut session: ProcessSession,
    sinks: MobileMediaSinks<'_>,
    loaded: &mut alpha2_host_plugins::PluginProcessor,
) -> Result<serde_json::Map<String, Value>, Alpha2Error> {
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
    match sealed.publish_all(&summaries) {
        Ok(entries) => Ok(entries),
        Err(error) => {
            loaded.discard();
            Err(error)
        }
    }
}

fn execute_process_plugin(exec: ProcessExecution<'_>) -> Result<String, Alpha2Error> {
    use alpha2_host_plugins::{LoadRequest, load_processor};

    let ProcessExecution {
        session,
        request,
        plugin,
        run,
        outputs,
        made_from,
        reporter,
        gate,
        cancel,
    } = exec;
    let mut bundled = plugin.bundled_fetch();
    let policy = plugin.policy_for_renderer(session.engine_config().renderer);
    let mut loaded = load_processor(
        LoadRequest {
            manifest: plugin.manifest(),
            manifest_sha256: plugin.manifest_sha256(),
            params: &run.params,
            supplied: plugin.supplied(),
        },
        &policy,
        &mut bundled,
        cancel,
    )
    .map_err(crate::plugin::plugin_error)?;
    let descriptor = loaded.describe().clone();
    let project = Project::from_json(&request.project_json)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    let engine_request = EngineProcessRequest {
        processor: run
            .processor
            .clone()
            .unwrap_or_else(|| descriptor.id.clone()),
        version: run.version.unwrap_or(descriptor.version),
        params: run.params.clone(),
        input: run.input.clone(),
        outputs: outputs.keys().cloned().collect(),
    };
    let process_session = ProcessSession::new(&project, &descriptor, engine_request)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    let frame_rate = process_session
        .context()
        .frame_rate
        .unwrap_or(project.settings.frame_rate);
    let renderer = CpuRenderer::new(crate::export::plugin_draw_threads());
    let mut supplier = open_supplier(
        session,
        &renderer,
        &MediaInputs {
            project: &project,
            input: &run.input,
            descriptor_input: &descriptor.input,
            assets: &request.assets,
            frames: &request.frames,
            resources: &request.resources,
            effect_assets: &request.effect_assets,
            effects_json: request.effects_json.as_deref(),
            pcm_audio_fallback: true,
        },
        cancel,
    )?;
    let mut sinks = MobileMediaSinks::new(
        &descriptor,
        outputs,
        frame_rate,
        run.input.range.start(),
        existing_output(request.overwrite),
        session.video_encoders(),
        cancel,
    )?;
    let process_session = match run_processor(
        process_session,
        &mut supplier,
        &mut loaded,
        &mut sinks,
        reporter,
        gate,
        cancel,
    ) {
        Ok(session) => session,
        Err(error) => {
            loaded.discard();
            sinks.abort_all();
            return Err(error);
        }
    };
    let output_entries = finish_process_run(process_session, sinks, &mut loaded)?;
    Ok(process_outcome_json(
        &descriptor,
        &run,
        made_from.as_ref(),
        &loaded.made_by(),
        output_entries,
    ))
}

fn process_outcome_json(
    descriptor: &Descriptor,
    run: &ProcessRunJson,
    made_from: Option<&MediaFingerprint>,
    plugin_made_by: &alpha2_model::MadeByPlugin,
    output_entries: serde_json::Map<String, Value>,
) -> String {
    let made_by = json!({
        "processor": descriptor.id,
        "version": descriptor.version,
        "params": run.params,
        "input": run.input,
        "input_fingerprint": made_from.filter(|_| run.input.from == InputFrom::Source),
        "plugin": plugin_made_by,
    });
    json!({
        "outputs": output_entries,
        "madeBy": made_by,
    })
    .to_string()
}

#[uniffi::export]
impl Alpha2 {
    /// Starts processor `plugin` over `request` on a library thread, writing derived audio to
    /// 32-bit float WAV and video mattes to full-range MP4 files under `request.outputs`.
    ///
    /// Each `video_matte` output entry reports the codec used (`"h264"` on mobile); other hosts
    /// may write a different codec. Outputs publish only after every requested output finishes,
    /// and existing destinations fail unless `request.overwrite` is `true`.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for an invalid project, request, or output path (including
    /// an output matching an input or supplied resource); `PLUGIN_LOAD_FAILED` when `plugin` is
    /// not a processor. Everything later, including `PLUGIN_*`, `EXTRACTOR_FAILED`, `IO_ERROR`,
    /// and sink errors, is the handle's [`ProcessHandle::outcome`] result.
    #[uniffi::method(default(progress = None))]
    pub fn process_plugin(
        self: Arc<Self>,
        request: ProcessRequest,
        plugin: Arc<crate::plugin::Plugin>,
        progress: Option<Arc<dyn RunProgress>>,
    ) -> Result<Arc<ProcessHandle>, Alpha2Error> {
        use alpha2_engine::extract::PluginKind;
        use alpha2_host_plugins::{PluginError, codes};

        if plugin.manifest().kind != PluginKind::Processor {
            return Err(crate::plugin::plugin_error(PluginError::new(
                codes::LOAD_FAILED,
                format!(
                    "plugin {} is an extractor and cannot be run with process_plugin",
                    plugin.manifest().id
                ),
            )));
        }
        let problems = crate::session::project_problems(&request.project_json);
        if !problems.is_empty() {
            return Err(Alpha2Error::InvalidInput { problems });
        }
        let outputs = validate_outputs(&request.outputs)?;
        request
            .inputs()
            .refuse_outputs_with(outputs.values(), plugin.supplied())?;
        let run = ProcessRunJson::parse(&request.request_json)?;
        let made_from: Option<MediaFingerprint> = request
            .made_from_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|error| Alpha2Error::invalid(format!("invalid made_from_json: {error}")))?;

        let gate = self.pause_gate();
        let handle = Arc::new(ProcessHandle {
            job: Job::new("process"),
            gate: Arc::clone(&gate),
        });
        let cancel = handle.job.cancel_token().clone();
        let reporter = Arc::new(ProgressReporter::new(progress));
        handle.job.spawn("alpha2-process", move || {
            let outcome = execute_process_plugin(ProcessExecution {
                session: &self,
                request: &request,
                plugin: &plugin,
                run,
                outputs: &outputs,
                made_from,
                reporter: &reporter,
                gate: &gate,
                cancel: &cancel,
            });
            reporter.failure().map_or(outcome, Err)
        })?;
        Ok(handle)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{Mutex, PoisonError};

    use alpha2_container::{ContainerReader, Mp4Reader};
    use alpha2_engine::extract::Supplier;
    use alpha2_host_media::rate_control::AppliedRateControl;
    use bytes::Bytes;

    use super::*;

    fn scratch_dir(name: &str) -> alpha2_test_support::ScratchDir {
        alpha2_test_support::scratch_dir(&format!("mobile-process-{name}"))
    }

    fn read_wav_f32(path: &Path) -> (u16, u16, u32, Vec<f32>) {
        let bytes = std::fs::read(path).expect("wav");
        assert!(bytes.len() >= 44);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 16);
        let format_tag = u16::from_le_bytes(bytes[20..22].try_into().unwrap());
        let channels = u16::from_le_bytes(bytes[22..24].try_into().unwrap());
        let rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        let bits = u16::from_le_bytes(bytes[34..36].try_into().unwrap());
        assert_eq!(bits, 32);
        assert_eq!(&bytes[36..40], b"data");
        let data_bytes = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
        assert_eq!(bytes.len(), 44 + data_bytes);
        let riff_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        assert_eq!(riff_size, 36 + data_bytes);
        let samples = bytes[44..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&chunk| f32::from_le_bytes(chunk))
            .collect();
        (format_tag, channels, rate, samples)
    }

    #[test]
    fn float_wav_sink_writes_ieee_float_interleaved_rebased_and_zero_filled() {
        let dir = scratch_dir("wav-rebase");
        let path = dir.join("out.wav");
        let cancel = CancelToken::default();
        let mut sink = FloatWavSink::create(
            OutputTarget::replacing(&path),
            48_000,
            &SpeakerLayout::STEREO,
            100,
        )
        .expect("create");
        sink.write_block(100, 2, 48_000, 2, &[0.25, 0.5, -0.25, -0.5], &cancel)
            .expect("first block");
        sink.write_block(105, 1, 48_000, 2, &[0.75, -0.75], &cancel)
            .expect("second block");
        let report = sink.finish(&cancel).expect("finish");
        assert_eq!(report.frames, 6);
        assert_eq!(report.bytes, 44 + 6 * 2 * 4);
        assert_eq!(report.sha256, sha256(&path, &cancel).expect("sha256"));

        let (tag, channels, rate, samples) = read_wav_f32(&path);
        assert_eq!(tag, 3);
        assert_eq!(channels, 2);
        assert_eq!(rate, 48_000);
        assert_eq!(
            samples,
            vec![
                0.25, -0.25, 0.5, -0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.75, -0.75
            ]
        );
    }

    #[test]
    fn float_wav_sink_writes_a_mask_for_other_speakers() {
        use alpha2_media::Speaker::{BackCenter, FrontCenter, FrontLeft, FrontRight};
        let dir = scratch_dir("wav-speakers");
        let cancel = CancelToken::default();
        for (name, speakers, mask, frame) in [
            (
                "mask",
                [FrontCenter, FrontLeft, FrontRight],
                0x7,
                [0.5_f32, 0.75, 0.25],
            ),
            (
                "no-positions",
                [BackCenter, FrontLeft, FrontLeft],
                0,
                [0.25, 0.5, 0.75],
            ),
        ] {
            let path = dir.join(format!("{name}.wav"));
            let speakers = SpeakerLayout::new(&speakers).expect("a layout");
            let mut sink =
                FloatWavSink::create(OutputTarget::replacing(&path), 48_000, &speakers, 0)
                    .expect("create");
            sink.write_block(0, 1, 48_000, 3, &[0.25, 0.5, 0.75], &cancel)
                .expect("block");
            let report = sink.finish(&cancel).expect("finish");
            assert_eq!(report.bytes, 68 + 12);
            let bytes = std::fs::read(&path).expect("wav");
            let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("word"));
            assert_eq!(word(4), 60 + 12);
            assert_eq!(bytes[20..22], [0xfe, 0xff], "{name}");
            assert_eq!(word(40), mask, "{name}");
            assert_eq!(&bytes[60..64], b"data");
            assert_eq!(word(64), 12);
            let written = bytes[68..]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|sample| f32::from_le_bytes(*sample))
                .collect::<Vec<_>>();
            assert_eq!(written, frame, "{name}");
        }
    }

    #[test]
    fn float_wav_sink_refuses_overlap_format_change_non_finite_and_4gib_cap() {
        let dir = scratch_dir("wav-refuse");
        let path = dir.join("refused.wav");
        let cancel = CancelToken::default();
        let mut sink = FloatWavSink::create(
            OutputTarget::replacing(&path),
            48_000,
            &SpeakerLayout::MONO,
            10,
        )
        .expect("create");
        sink.write_block(10, 4, 48_000, 1, &[0.1, 0.2, 0.3, 0.4], &cancel)
            .expect("initial");

        assert!(matches!(
            sink.write_block(9, 1, 48_000, 1, &[0.5], &cancel),
            Err(EncodeError::InvalidTimestamp)
        ));
        assert!(matches!(
            sink.write_block(13, 1, 48_000, 1, &[0.5], &cancel),
            Err(EncodeError::InvalidTimestamp)
        ));
        assert!(matches!(
            sink.write_block(14, 1, 44_100, 1, &[0.5], &cancel),
            Err(EncodeError::Adapter(_))
        ));
        assert!(matches!(
            sink.write_block(14, 1, 48_000, 2, &[0.5, 0.5], &cancel),
            Err(EncodeError::Adapter(_))
        ));
        assert!(matches!(
            sink.write_block(14, 1, 48_000, 1, &[f32::NAN], &cancel),
            Err(EncodeError::Adapter(_))
        ));
        assert!(matches!(
            sink.write_block(14, 1, 48_000, 1, &[f32::INFINITY], &cancel),
            Err(EncodeError::Adapter(_))
        ));
        let overflow_err = sink
            .write_block(1_100_000_000, 1, 48_000, 1, &[0.0], &cancel)
            .expect_err("4 GiB cap refused");
        assert!(overflow_err.to_string().contains("4 GiB"), "{overflow_err}");

        drop(sink);
        assert!(!path.exists());
        let leftover: Vec<_> = std::fs::read_dir(&dir)
            .expect("dir")
            .filter_map(Result::ok)
            .collect();
        assert!(leftover.is_empty(), "leftover files: {leftover:?}");
    }

    #[test]
    fn float_wav_sink_discards_partial_on_cancel_and_pads_from_range_start() {
        let dir = scratch_dir("wav-origin-cancel");
        let padded_path = dir.join("padded.wav");
        let cancel = CancelToken::default();
        let mut padded = FloatWavSink::create(
            OutputTarget::from(&padded_path),
            48_000,
            &SpeakerLayout::MONO,
            48_000,
        )
        .expect("create");
        padded
            .write_block(48_480, 4, 48_000, 1, &[0.25, 0.5, 0.75, 1.0], &cancel)
            .expect("write offset block");
        let report = padded.finish(&cancel).expect("finish");
        assert_eq!(report.frames, 484);
        assert_eq!(report.bytes, 44 + 484 * 4);
        let (_, channels, rate, samples) = read_wav_f32(&padded_path);
        assert_eq!(channels, 1);
        assert_eq!(rate, 48_000);
        assert_eq!(samples.len(), 484);
        assert!(samples[..480].iter().all(|&sample| sample == 0.0));
        assert_eq!(&samples[480..], &[0.25, 0.5, 0.75, 1.0]);

        let cancelled_path = dir.join("cancelled.wav");
        let cancelled_token = CancelToken::default();
        let mut sink = FloatWavSink::create(
            OutputTarget::replacing(&cancelled_path),
            48_000,
            &SpeakerLayout::MONO,
            0,
        )
        .expect("create");
        sink.write_block(0, 2, 48_000, 1, &[0.1, 0.2], &cancelled_token)
            .expect("write");
        cancelled_token.cancel();
        assert!(matches!(
            sink.seal_report(&cancelled_token),
            Err(EncodeError::Cancelled)
        ));
        assert!(!cancelled_path.exists());
    }

    #[derive(Clone, Debug)]
    pub(crate) struct RecordedFrame {
        pub pts: i64,
        pub keyframe: bool,
        pub y: Vec<u8>,
        pub u: Vec<u8>,
        pub v: Vec<u8>,
    }

    #[derive(Default)]
    pub(crate) struct RecordingState {
        pub configs: Vec<VideoEncodeConfig>,
        pub frames: Vec<RecordedFrame>,
    }

    pub(crate) struct RecordingVideoEncoders {
        pub state: Arc<Mutex<RecordingState>>,
    }

    impl RecordingVideoEncoders {
        pub(crate) fn new() -> (Self, Arc<Mutex<RecordingState>>) {
            let state = Arc::new(Mutex::new(RecordingState::default()));
            (
                Self {
                    state: Arc::clone(&state),
                },
                state,
            )
        }
    }

    struct RecordingBackend {
        state: Arc<Mutex<RecordingState>>,
        packets: VecDeque<EncodedPacket>,
        ended: bool,
    }

    impl VideoEncodeBackend for RecordingBackend {
        fn name(&self) -> &'static str {
            "mock-h264"
        }

        fn hardware(&self) -> bool {
            false
        }

        fn timescale(&self) -> u32 {
            30_000
        }

        fn submit(
            &mut self,
            pts: i64,
            planes: &[PlaneBuffer],
            keyframe: bool,
        ) -> Result<Submit, EncodeError> {
            assert_eq!(planes.len(), 3);
            self.state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .frames
                .push(RecordedFrame {
                    pts,
                    keyframe,
                    y: planes[0].bytes.clone(),
                    u: planes[1].bytes.clone(),
                    v: planes[2].bytes.clone(),
                });
            let nal_type = if keyframe { 0x65_u8 } else { 0x41_u8 };
            let data = Bytes::from(vec![0, 0, 0, 2, nal_type, 0x88]);
            self.packets.push_back(EncodedPacket {
                pts,
                dts: pts,
                keyframe,
                data,
            });
            Ok(Submit::Accepted)
        }

        fn receive(&mut self, _wait: bool) -> Result<EncodePoll, EncodeError> {
            Ok(match self.packets.pop_front() {
                Some(packet) => EncodePoll::Packet(packet),
                None if self.ended => EncodePoll::Drained,
                None => EncodePoll::Pending,
            })
        }

        fn finish_input(&mut self) -> Result<(), EncodeError> {
            self.ended = true;
            Ok(())
        }

        fn codec_private(&self) -> Option<Bytes> {
            // ISO/IEC 14496-15 avcC record (High profile, 4-byte NAL length).
            Some(Bytes::from_static(&[
                0x01, 0x64, 0x00, 0x1f, 0xff, 0xe1, 0x00, 0x04, 0x67, 0x64, 0x00, 0x1f, 0x01, 0x00,
                0x02, 0x68, 0xee,
            ]))
        }

        fn applied_rate_control(&self) -> AppliedRateControl {
            AppliedRateControl::Quality
        }
    }

    impl VideoEncoders for RecordingVideoEncoders {
        fn open(
            &self,
            config: &VideoEncodeConfig,
        ) -> Result<Box<dyn VideoEncodeBackend>, EncodeError> {
            self.state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .configs
                .push(*config);
            Ok(Box::new(RecordingBackend {
                state: Arc::clone(&self.state),
                packets: VecDeque::new(),
                ended: false,
            }))
        }
    }

    #[test]
    fn matte_sink_writes_full_range_bt709_mp4_with_short_gop_and_neutral_chroma() {
        let dir = scratch_dir("matte-mp4");
        let path = dir.join("matte.mp4");
        let (encoders, state) = RecordingVideoEncoders::new();
        let fps = FrameRate::new(30, 1).expect("fps");
        let cancel = CancelToken::default();
        let mut sink =
            MobileMatteSink::create(OutputTarget::replacing(&path), 64, 64, fps, &encoders)
                .expect("create matte sink");
        let mut luma = vec![0_u8; 64 * 64];
        luma[0] = 0;
        luma[64 * 16 + 16] = 255;
        luma[64 * 32 + 32] = 128;
        for index in 0..16_i64 {
            sink.write_luma8(MediaTime(index * 4000), &luma, &cancel)
                .expect("write frame");
        }
        let report = sink.finish(&cancel).expect("finish");
        assert_eq!(report.frames, 16);
        assert!(report.bytes > 0);
        assert_eq!(report.sha256, sha256(&path, &cancel).expect("hash"));

        let recorded = state.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(recorded.configs.len(), 1);
        let config = recorded.configs[0];
        assert_eq!(config.codec, alpha2_media::VideoCodec::H264);
        assert_eq!(config.color, MATTE_COLOR);
        assert_eq!(config.color.range, ColorRange::Full);
        assert_eq!(config.keyframe_interval, 15);
        assert_eq!(config.layout, PixelLayout::YUV420P);
        assert_eq!(recorded.frames.len(), 16);
        assert_eq!(recorded.frames[0].pts, 0);
        assert_eq!(recorded.frames[1].pts, 1000);
        assert!(recorded.frames[0].keyframe);
        assert!(!recorded.frames[1].keyframe);
        assert!(recorded.frames[15].keyframe);
        assert_eq!(recorded.frames[0].y[0], 0);
        assert_eq!(recorded.frames[0].y[64 * 16 + 16], 255);
        assert_eq!(recorded.frames[0].y[64 * 32 + 32], 128);
        assert!(recorded.frames[0].u.iter().all(|&byte| byte == 128));
        assert!(recorded.frames[0].v.iter().all(|&byte| byte == 128));

        let mut reader = Mp4Reader::open(&path).expect("parse mp4");
        let track_info = reader
            .tracks()
            .iter()
            .find(|track| track.kind == TrackKind::Video)
            .expect("video track");
        let track_id = track_info.id;
        let video_track = track_info.video.as_ref().expect("video");
        assert_eq!(video_track.width, 64);
        assert_eq!(video_track.height, 64);
        assert_eq!(video_track.color, Some(MATTE_COLOR));
        let mut count = 0_u64;
        while reader.next_packet(track_id).expect("read").is_some() {
            count += 1;
        }
        assert_eq!(count, 16);
    }

    #[test]
    fn matte_sink_refuses_odd_dimensions_non_monotonic_pts_and_cleans_up_on_drop() {
        let dir = scratch_dir("matte-refuse");
        let (encoders, _) = RecordingVideoEncoders::new();
        let fps = FrameRate::new(30, 1).expect("fps");
        let cancel = CancelToken::default();

        assert!(
            MobileMatteSink::create(
                OutputTarget::replacing(dir.join("odd.mp4")),
                63,
                64,
                fps,
                &encoders,
            )
            .is_err()
        );

        let path = dir.join("aborted.mp4");
        let mut sink =
            MobileMatteSink::create(OutputTarget::replacing(&path), 64, 64, fps, &encoders)
                .expect("create");
        sink.write_luma8(MediaTime(4000), &vec![255; 64 * 64], &cancel)
            .expect("first");
        assert!(matches!(
            sink.write_luma8(MediaTime(4000), &vec![255; 64 * 64], &cancel),
            Err(EncodeError::InvalidTimestamp)
        ));
        drop(sink);
        assert!(!path.exists());
        let leftover: Vec<_> = std::fs::read_dir(&dir)
            .expect("dir")
            .filter_map(Result::ok)
            .collect();
        assert!(leftover.is_empty(), "leftover files: {leftover:?}");
    }

    #[test]
    fn validate_outputs_refuses_empty_relative_and_duplicate_paths() {
        assert!(validate_outputs(&HashMap::new()).is_err());
        assert!(
            validate_outputs(&HashMap::from([("audio".into(), "relative.wav".into())])).is_err()
        );
        let abs = std::env::temp_dir().join("same.wav");
        let abs_str = abs.to_string_lossy().into_owned();
        assert!(
            validate_outputs(&HashMap::from([
                ("a".into(), abs_str.clone()),
                ("b".into(), abs_str),
            ]))
            .is_err()
        );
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
        let mut sinks = MobileMediaSinks::new(
            &two_audio_descriptor(),
            &outputs,
            FrameRate::new(30, 1).expect("fps"),
            MediaTime(0),
            ExistingOutput::Replace,
            None,
            &cancel,
        )
        .expect("sinks");

        sinks
            .audio_block("a", 0, 16, 48_000, &SpeakerLayout::MONO, &[0.25; 16])
            .expect("write a");
        let a_partials = partial_files(&dir);
        assert_eq!(a_partials.len(), 1);
        sinks
            .audio_block("b", 0, 16, 48_000, &SpeakerLayout::MONO, &[0.5; 16])
            .expect("write b");

        let b_partials: Vec<PathBuf> = partial_files(&dir)
            .into_iter()
            .filter(|path| !a_partials.contains(path))
            .collect();
        assert_eq!(b_partials.len(), 1);
        std::fs::remove_file(&b_partials[0]).expect("remove b partial");

        let err = sinks
            .seal_all()
            .err()
            .expect("second sink failing during seal must fail");
        assert_ne!(err.code(), "CANCELLED");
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
        let mut sinks = MobileMediaSinks::new(
            &two_audio_descriptor(),
            &outputs,
            FrameRate::new(30, 1).expect("fps"),
            MediaTime(0),
            ExistingOutput::Replace,
            None,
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
        assert_eq!(err.code(), "CANCELLED");
        assert_eq!(std::fs::read(&first).expect("first"), b"keep-first");
        assert!(!second.exists());
        assert_eq!(partial_files(&dir).len(), 0);
    }

    #[test]
    fn a_cancel_once_the_first_output_is_in_place_is_too_late() {
        let dir = scratch_dir("cancel-too-late");
        let paths = ["a", "b"].map(|name| dir.join(format!("{name}.wav")));
        for (step, at, replaced) in [("sync", 2, false), ("rename", 1, true)] {
            for path in &paths {
                std::fs::write(path, b"earlier").expect("an older file");
            }
            let cancel = CancelToken::default();
            let mut sinks = MobileMediaSinks::new(
                &two_audio_descriptor(),
                &["a", "b"]
                    .map(String::from)
                    .into_iter()
                    .zip(paths.clone())
                    .collect(),
                FrameRate::new(30, 1).expect("fps"),
                MediaTime(0),
                ExistingOutput::Replace,
                None,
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
            let (token, steps) = (cancel.clone(), std::cell::Cell::new(0));
            alpha2_host_media::partial::hooks::ON_EVENT.set(Some(Box::new(move |event| {
                if event == step {
                    steps.set(steps.get() + 1);
                    if steps.get() == at {
                        token.cancel();
                    }
                }
            })));
            let published = sealed.publish_all(&summaries);
            alpha2_host_media::partial::hooks::ON_EVENT.set(None);
            assert!(cancel.is_cancelled(), "{step} {at} is never reached");
            assert_eq!(published.is_ok(), replaced, "{step}: {published:?}");
            if let Err(error) = published {
                assert_eq!(error.code(), "CANCELLED");
            }
            for path in &paths {
                let bytes = std::fs::read(path).expect("an output");
                assert_eq!(bytes != b"earlier", replaced, "{step}: {}", path.display());
            }
            assert_eq!(partial_files(&dir).len(), 0);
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
        let mut sinks = MobileMediaSinks::new(
            &two_audio_descriptor(),
            &outputs,
            FrameRate::new(30, 1).expect("fps"),
            MediaTime(0),
            ExistingOutput::Replace,
            None,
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
        std::fs::create_dir(&second).expect("block second destination");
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
        let text = err.to_string();
        assert!(
            text.contains("already in place") && text.contains(&first.display().to_string()),
            "{text}"
        );
        assert!(first.exists());
        assert!(partial_files(&dir).iter().all(|path| {
            !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains("a2partial"))
        }));
    }

    struct SilentProcessor(Descriptor);

    impl Processor for SilentProcessor {
        fn describe(&self) -> &Descriptor {
            &self.0
        }
        fn begin(
            &mut self,
            _context: &alpha2_engine::extract::RunContext,
        ) -> Result<(), ExtractorError> {
            Ok(())
        }
        fn pass(&mut self, _pass: &PassInfo) -> Result<(), ExtractorError> {
            Ok(())
        }
        fn video(
            &mut self,
            _frame: &alpha2_engine::extract::VideoInput,
            _out: &mut ProcessEmitter,
        ) -> Result<(), ExtractorError> {
            Ok(())
        }
        fn audio(
            &mut self,
            _block: &alpha2_engine::extract::AudioInput,
            _out: &mut ProcessEmitter,
        ) -> Result<(), ExtractorError> {
            Ok(())
        }
        fn end(&mut self, _emit: &mut ProcessEmitter) -> Result<(), ExtractorError> {
            Ok(())
        }
    }

    struct SilentSupplier;

    impl RunSupplier for SilentSupplier {}

    impl Supplier for SilentSupplier {
        fn audio(&mut self, need: &Need) -> Result<alpha2_engine::extract::SuppliedAudio, String> {
            let Need::TimelineAudio { frames, .. } = *need else {
                return Err("unexpected need".into());
            };
            Ok(alpha2_engine::extract::SuppliedAudio {
                speakers: SpeakerLayout::STEREO,
                samples: vec![0.0_f32; (frames as usize) * 2],
            })
        }
        fn frame(
            &mut self,
            _need: &Need,
        ) -> Result<Option<alpha2_engine::extract::SuppliedFrame>, String> {
            Err("unexpected video need".into())
        }
    }

    #[test]
    fn empty_audio_output_fails_session_finish_and_writes_nothing() {
        use std::collections::BTreeSet;

        let dir = scratch_dir("empty-audio");
        let out_wav = dir.join("empty.wav");
        let project: Project = serde_json::from_value(json!({
            "id": "p",
            "name": "P",
            "schema_version": 1,
            "settings": {
                "frame_rate": { "num": 30, "den": 1 },
                "width": 64,
                "height": 64,
                "sample_rate": 48_000,
            },
            "sources": [],
            "timeline": { "tracks": [] }
        }))
        .expect("project");
        let descriptor = two_audio_descriptor();
        let req = EngineProcessRequest {
            processor: descriptor.id.clone(),
            version: descriptor.version,
            params: serde_json::Map::new(),
            input: serde_json::from_value(json!({
                "from": "timeline",
                "range": { "start": 0, "end": 12_000 }
            }))
            .expect("input"),
            outputs: BTreeSet::from(["a".to_owned()]),
        };
        let session = ProcessSession::new(&project, &descriptor, req).expect("session");
        let cancel = CancelToken::default();
        let outputs = BTreeMap::from([("a".to_owned(), out_wav.clone())]);
        let mut sinks = MobileMediaSinks::new(
            &descriptor,
            &outputs,
            project.settings.frame_rate,
            MediaTime(0),
            ExistingOutput::Refuse,
            None,
            &cancel,
        )
        .expect("sinks");
        let mut supplier = SilentSupplier;
        let mut processor = SilentProcessor(descriptor);
        let reporter = ProgressReporter::new(None);
        let gate = PauseGate::default();
        let mut session = run_processor(
            session,
            &mut supplier,
            &mut processor,
            &mut sinks,
            &reporter,
            &gate,
            &cancel,
        )
        .expect("run finishes before session verdict");
        let mut sealed = sinks.seal_all().expect("seal");
        let err = session
            .finish()
            .map_err(session_finish_error)
            .expect_err("empty audio must fail finish");
        sealed.abort_all();
        assert_eq!(err.code(), "EXTRACTOR_FAILED");
        assert!(!out_wav.exists());
        assert_eq!(partial_files(&dir).len(), 0);
    }

    #[test]
    fn mobile_sinks_honors_overwrite_and_range_start_padding() {
        let dir = scratch_dir("overwrite-range");
        let existing_wav = dir.join("existing.wav");
        std::fs::write(&existing_wav, b"keep-me").expect("existing");
        let cancel = CancelToken::default();
        let outputs = BTreeMap::from([("a".to_owned(), existing_wav.clone())]);
        let range_start = MediaTime(120_000);
        let origin = range_start_sample(range_start, 48_000);
        assert_eq!(origin, 48_000);

        let mut refuse_sinks = MobileMediaSinks::new(
            &two_audio_descriptor(),
            &outputs,
            FrameRate::new(30, 1).expect("fps"),
            range_start,
            ExistingOutput::Refuse,
            None,
            &cancel,
        )
        .expect("sinks");
        assert!(
            refuse_sinks
                .audio_block("a", origin, 8, 48_000, &SpeakerLayout::MONO, &[0.25; 8])
                .is_err()
        );
        let err = refuse_sinks.take_error("fallback".into());
        assert_eq!(err.code(), "IO_ERROR");
        assert_eq!(std::fs::read(&existing_wav).expect("kept"), b"keep-me");

        let mut replace_sinks = MobileMediaSinks::new(
            &two_audio_descriptor(),
            &outputs,
            FrameRate::new(30, 1).expect("fps"),
            range_start,
            ExistingOutput::Replace,
            None,
            &cancel,
        )
        .expect("sinks");
        replace_sinks
            .audio_block(
                "a",
                origin + 480,
                16,
                48_000,
                &SpeakerLayout::MONO,
                &[0.5; 16],
            )
            .expect("write offset block");
        let sealed = replace_sinks.seal_all().expect("seal");
        let summaries = BTreeMap::from([(
            "a".to_owned(),
            OutputSummary::Audio {
                sample_rate: 48_000,
                channels: 1,
                frames: 16,
                range_start_sample: origin,
            },
        )]);
        let entries = sealed.publish_all(&summaries).expect("publish");
        assert_eq!(entries["a"]["frames"], json!(496));
        let (_, _, _, samples) = read_wav_f32(&existing_wav);
        assert_eq!(samples.len(), 496);
        assert!(samples[..480].iter().all(|&sample| sample == 0.0));
        assert!(
            samples[480..]
                .iter()
                .all(|&sample| (sample - 0.5).abs() < 1e-6)
        );
    }

    #[test]
    fn matte_sink_reports_h264_codec_in_published_entry() {
        let dir = scratch_dir("matte-codec");
        let matte_path = dir.join("matte.mp4");
        let cancel = CancelToken::default();
        let (encoders, _) = RecordingVideoEncoders::new();
        let matte_desc: Descriptor = serde_json::from_value(json!({
            "id": "com.example.matte",
            "version": 1,
            "input": { "media": "video", "from": ["timeline"], "format": "rgba8" },
            "outputs": [{ "name": "matte", "kind": "video_matte", "format": "luma8" }]
        }))
        .expect("matte descriptor");
        let matte_outputs = BTreeMap::from([("matte".to_owned(), matte_path)]);
        let mut matte_sinks = MobileMediaSinks::new(
            &matte_desc,
            &matte_outputs,
            FrameRate::new(30, 1).expect("fps"),
            MediaTime(0),
            ExistingOutput::Refuse,
            Some(Arc::new(encoders)),
            &cancel,
        )
        .expect("matte sinks");
        matte_sinks
            .mask_frame(
                "matte",
                MediaTime(0),
                64,
                64,
                MaskFormat::Luma8,
                &[128; 64 * 64],
            )
            .expect("mask frame");
        let sealed_matte = matte_sinks.seal_all().expect("seal matte");
        let matte_summaries = BTreeMap::from([(
            "matte".to_owned(),
            OutputSummary::VideoMatte {
                width: 64,
                height: 64,
                frames: 1,
            },
        )]);
        let matte_entries = sealed_matte
            .publish_all(&matte_summaries)
            .expect("publish matte");
        assert_eq!(matte_entries["matte"]["codec"], json!("h264"));
    }

    #[test]
    fn matte_sink_counts_from_the_range_start() {
        let matte_desc: Descriptor = serde_json::from_value(json!({
            "id": "com.example.matte",
            "version": 1,
            "input": { "media": "video", "from": ["source"], "format": "rgba8" },
            "outputs": [{ "name": "matte", "kind": "video_matte", "format": "luma8" }]
        }))
        .expect("matte descriptor");
        let cancel = CancelToken::default();
        for (range_start, expected) in [(0, [0, 1000, 2000]), (2000, [0, 500, 1500])] {
            let dir = scratch_dir("matte-range-start");
            let path = dir.join("matte.mp4");
            let (encoders, state) = RecordingVideoEncoders::new();
            let mut sinks = MobileMediaSinks::new(
                &matte_desc,
                &BTreeMap::from([("matte".to_owned(), path)]),
                FrameRate::new(30, 1).expect("fps"),
                MediaTime(range_start),
                ExistingOutput::Refuse,
                Some(Arc::new(encoders)),
                &cancel,
            )
            .expect("matte sinks");
            for time in [0, 4000, 8000] {
                sinks
                    .mask_frame(
                        "matte",
                        MediaTime(time),
                        64,
                        64,
                        MaskFormat::Luma8,
                        &[128; 64 * 64],
                    )
                    .expect("mask frame");
            }
            let recorded = state.lock().unwrap_or_else(PoisonError::into_inner);
            let times: Vec<_> = recorded.frames.iter().map(|frame| frame.pts).collect();
            assert_eq!(times, expected, "from {range_start}");
        }
    }

    #[test]
    fn an_output_over_any_input_or_supplied_path_is_refused() {
        let dir = scratch_dir("input-collision");
        let asset_file = dir.join("source.wav");
        let effect_file = dir.join("lut.cube");
        let frame_file = dir.join("frame-1.png");
        let resource_file = dir.join("logo.png");
        let supplied_file = dir.join("weights.bin");
        let supplied_dir = dir.join("model-dir");
        let inside_supplied = supplied_dir.join("nested.wav");
        std::fs::create_dir_all(&supplied_dir).expect("supplied dir");
        for file in [
            &asset_file,
            &effect_file,
            &frame_file,
            &resource_file,
            &supplied_file,
            &inside_supplied,
        ] {
            std::fs::write(file, b"input").expect("input");
        }
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let request = ProcessRequest {
            assets: HashMap::from([("a".to_owned(), text(&asset_file))]),
            effect_assets: HashMap::from([("lut".to_owned(), text(&effect_file))]),
            frames: HashMap::from([("seq".to_owned(), vec![String::new(), text(&frame_file)])]),
            resources: HashMap::from([(
                "svg".to_owned(),
                HashMap::from([("logo.png".to_owned(), text(&resource_file))]),
            )]),
            ..ProcessRequest::default()
        };
        let supplied = BTreeMap::from([
            ("weights".to_owned(), supplied_file.clone()),
            ("dir".to_owned(), supplied_dir),
        ]);

        for (colliding, named) in [
            (&asset_file, "the asset \"a\""),
            (&effect_file, "the effect asset \"lut\""),
            (&frame_file, "a frame of \"seq\""),
            (&resource_file, "the resource \"logo.png\" of \"svg\""),
            (&supplied_file, "the supplied resource \"weights\""),
            (&inside_supplied, "the supplied resource \"dir\""),
        ] {
            let err = request
                .inputs()
                .refuse_outputs_with([colliding], &supplied)
                .expect_err("colliding output must be refused");
            assert_eq!(err.code(), "INVALID_INPUT", "{err:?}");
            assert!(err.to_string().contains(named), "{err}");
        }

        let reserved = dir.join("derived.a2partial.wav");
        std::fs::write(&reserved, b"input").expect("input");
        let err = request
            .inputs()
            .refuse_outputs_with(
                [dir.join("derived.wav")],
                &BTreeMap::from([("weights".to_owned(), reserved.clone())]),
            )
            .expect_err("writing the output would delete the input");
        assert!(
            err.to_string()
                .contains("the supplied resource \"weights\""),
            "{err}"
        );
        std::fs::remove_file(&reserved).expect("the next case");

        let clean_out = dir.join("derived.wav");
        request
            .inputs()
            .refuse_outputs_with([&clean_out], &supplied)
            .expect("distinct output accepted");
    }
}
