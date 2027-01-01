//! One audio stream of a file summarized as the browser module's `WaveformBuilder` does.

use std::path::Path;
use std::sync::Arc;

use alpha2_audio::{MAX_WAVEFORM_LEVELS, WaveformSummary};
use alpha2_container::TrackKind;
use alpha2_host_media::DecodePolicy;
use alpha2_host_media::audio_stream::{AudioBackends, AudioStream, PcmOnly, WithPcm};
use alpha2_media::{CancelToken, DecodeError, Decoder};

use crate::error::Alpha2Error;
use crate::export::failed;
use crate::job::Job;
use crate::session::{Alpha2, PauseGate};

/// What [`Alpha2::waveform`] summarizes.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct WaveformRequest {
    /// The media file, inside the app's sandbox.
    pub path: String,
    /// The audio stream, counted over the file's audio streams in container order; the default
    /// stream when unset.
    pub stream: Option<u32>,
    /// Samples per bucket of the finest level, at the stream's own rate; at least 1.
    pub base_bucket: u32,
    /// Levels, each four times coarser than the one before: 1 to 16.
    pub levels: u32,
}

/// A stream's waveform summary.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct Waveform {
    /// Samples summarized per channel.
    pub frames: u64,
    /// The stream's samples per second, which the buckets count in.
    pub sample_rate: u32,
    /// Where the first bucket starts on the file's timeline, in samples of `sample_rate`.
    pub start_sample: i64,
    /// The levels, finest first.
    pub levels: Vec<WaveformLevel>,
}

/// One level of a [`Waveform`].
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct WaveformLevel {
    /// Samples per bucket; the last bucket may cover fewer.
    pub bucket_samples: u64,
    /// Per channel in the stream's speaker order, `min`, `max` and `rms` of each bucket in time
    /// order: three little-endian 32-bit floats per bucket.
    pub channels: Vec<Vec<u8>>,
}

/// A running waveform summary.
#[derive(uniffi::Object)]
pub struct WaveformHandle {
    job: Arc<Job<Waveform>>,
    gate: Arc<PauseGate>,
}

#[uniffi::export]
impl WaveformHandle {
    /// Stops at the next block; [`Self::outcome`] then returns [`Alpha2Error::Aborted`].
    pub fn cancel(&self) {
        self.job.cancel_token().cancel();
        self.gate.wake();
    }

    /// Whether the summary has finished, succeeded or not.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.job.is_finished()
    }

    /// The summary once the whole stream is decoded.
    ///
    /// # Errors
    /// `MISSING_INPUT` for a missing file; [`Alpha2Error::Unsupported`] (`INVALID_INPUT`) for a
    /// file without that audio stream or one no decoder here reads; `ALPHA2_ERROR` for damaged
    /// media; [`Alpha2Error::Aborted`] (`CANCELLED`) after [`Self::cancel`]; `INTERNAL` when its
    /// thread panicked; [`Alpha2Error::InvalidInput`] when the outcome was already taken.
    pub async fn outcome(&self) -> Result<Waveform, Alpha2Error> {
        self.job.outcome().await
    }
}

#[uniffi::export]
impl Alpha2 {
    /// Starts decoding one audio stream of a file at its own rate on a library thread and
    /// summarizes it as the browser module's `WaveformBuilder` does.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for an empty path, a zero bucket or a level count outside
    /// 1 to 16. Later failures are what [`WaveformHandle::outcome`] returns.
    pub fn waveform(&self, request: WaveformRequest) -> Result<Arc<WaveformHandle>, Alpha2Error> {
        let mut problems = Vec::new();
        if request.path.is_empty() {
            problems.push("the path is empty".to_owned());
        }
        if request.base_bucket == 0 {
            problems.push("the base bucket holds no samples".to_owned());
        }
        if !(1..=MAX_WAVEFORM_LEVELS).contains(&usize::try_from(request.levels).unwrap_or(0)) {
            problems.push(format!(
                "levels must be 1 to {MAX_WAVEFORM_LEVELS}, not {}",
                request.levels
            ));
        }
        if !problems.is_empty() {
            return Err(Alpha2Error::InvalidInput { problems });
        }
        let decoders = self
            .audio_backends()
            .unwrap_or_else(|| Arc::new(WithPcm(PcmOnly)) as Arc<dyn AudioBackends>);
        let handle = Arc::new(WaveformHandle {
            job: Job::new("waveform"),
            gate: self.pause_gate(),
        });
        let gate = Arc::clone(&handle.gate);
        let cancel = handle.job.cancel_token().clone();
        handle.job.spawn("alpha2-waveform", move || {
            summarize(&request, decoders, (&gate, &cancel))
        })?;
        Ok(handle)
    }
}

pub(crate) fn summarize(
    request: &WaveformRequest,
    decoders: Arc<dyn AudioBackends>,
    (gate, cancel): (&PauseGate, &CancelToken),
) -> Result<Waveform, Alpha2Error> {
    let path = Path::new(&request.path);
    if !path.is_file() {
        return Err(failed(
            "MISSING_INPUT",
            format!("no file at {}", request.path),
        ));
    }
    let reader = alpha2_container::open(path).map_err(DecodeError::from)?;
    let mut audio = reader
        .tracks()
        .iter()
        .enumerate()
        .filter(|(_, track)| track.kind == TrackKind::Audio);
    let index = match request.stream {
        None => alpha2_container::default_track(reader.tracks(), TrackKind::Audio),
        Some(ordinal) => audio
            .nth(usize::try_from(ordinal).unwrap_or(usize::MAX))
            .map(|(index, _)| index),
    }
    .ok_or_else(|| Alpha2Error::Unsupported {
        reason: match request.stream {
            Some(ordinal) => format!("the file has no audio stream {ordinal}"),
            None => "the file has no audio stream".into(),
        },
    })?;
    let sample_rate = reader.tracks()[index]
        .audio
        .as_ref()
        .map_or(0, |audio| audio.sample_rate);
    let mut stream = AudioStream::open(
        reader,
        index,
        decoders,
        sample_rate,
        DecodePolicy::default(),
    )?;
    let channels = stream.speakers().channels();
    let mut summary = WaveformSummary::new(
        channels,
        usize::try_from(request.base_bucket).unwrap_or(usize::MAX),
        usize::try_from(request.levels).unwrap_or(0),
    )
    .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    let mut start_sample = None;
    loop {
        gate.wait(cancel);
        if cancel.is_cancelled() {
            return Err(Alpha2Error::Aborted);
        }
        let block = match stream.next_block(cancel) {
            Err(_) if stream.cut_end().is_some() => None,
            block => block?,
        };
        let Some(block) = block else {
            break;
        };
        start_sample.get_or_insert(block.start_sample);
        let planes = block.channels.iter().map(Vec::as_slice).collect::<Vec<_>>();
        summary
            .push(&planes)
            .map_err(|error| failed("ALPHA2_ERROR", error.to_string()))?;
    }
    let waveform = summary.finish();
    Ok(Waveform {
        frames: waveform.frames,
        sample_rate,
        start_sample: start_sample.unwrap_or(0),
        levels: waveform
            .levels
            .into_iter()
            .map(|level| WaveformLevel {
                bucket_samples: u64::try_from(level.bucket_samples).unwrap_or(u64::MAX),
                channels: level
                    .channels
                    .iter()
                    .map(|buckets| {
                        crate::samples::bytes(
                            buckets
                                .iter()
                                .flat_map(|bucket| [bucket.min, bucket.max, bucket.rms]),
                        )
                    })
                    .collect(),
            })
            .collect(),
    })
}

#[cfg(test)]
#[path = "waveform_tests.rs"]
mod tests;
