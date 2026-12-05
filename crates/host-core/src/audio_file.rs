//! The sink of a file that holds sound only: an export without video, or a stem.

use std::collections::VecDeque;
use std::time::Duration;

use alpha2_container::{
    AudioCodec, AudioTrack, ContainerWriter, Packet, PcmFormat, TrackId, TrackInfo, TrackKind,
};
use alpha2_media::{
    AudioBlock, AudioBlockSink, CancelToken, EncodeError, PcmSampleFormat, SpeakerLayout,
};

use crate::audio_frames::EncoderAudioInput;
use crate::encode::{
    AudioEncodeBackend, AudioEncodeConfig, DRAIN_STALL, EncodePoll, EncodedPacket, Stall,
    container_audio_codec,
};
use crate::video_stream::Submit;

/// How a file that holds sound only stores it.
pub enum AudioFileEncoding {
    /// Encoded by an audio encoder session opened for the config.
    Encoded(Box<dyn AudioEncodeBackend>, AudioEncodeConfig),
    /// PCM samples at the project's rate, in the frame order of a WAVE file.
    Pcm {
        /// How each sample is stored.
        samples: PcmSampleFormat,
        /// The project's sample rate, which the audio arrives at.
        sample_rate: u32,
        /// The speakers, one plane each.
        speakers: SpeakerLayout,
    },
}

struct Encoded {
    encoder: Box<dyn AudioEncodeBackend>,
    input: EncoderAudioInput,
    config: AudioEncodeConfig,
    track: Option<TrackId>,
    queued: VecDeque<EncodedPacket>,
    submitted: i64,
    received: u64,
    finishing: bool,
}

struct Pcm {
    samples: PcmSampleFormat,
    speakers: SpeakerLayout,
    sample_rate: u32,
    track: TrackId,
    plane_order: Vec<usize>,
    interleaved: Vec<u8>,
}

enum Output {
    Encoded(Encoded),
    Pcm(Pcm),
}

/// Turns an export's mixed audio, or one tap of it, into the one track of a container.
///
/// An encoded track is added once the encoder has published its configuration record, and its
/// packets end where the input does, priming taken off. A PCM track is added at once and takes
/// each block as it comes.
pub struct AudioFileSink {
    writer: Option<Box<dyn ContainerWriter>>,
    output: Output,
    frames: u64,
    cancel: CancelToken,
    stall_limit: Duration,
}

impl std::fmt::Debug for AudioFileSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AudioFileSink")
            .field("encoder", &self.encoder_name())
            .field("frames", &self.frames)
            .finish_non_exhaustive()
    }
}

impl AudioFileSink {
    /// A sink writing `encoding` into `writer`; `cancel` stops its waits on a busy encoder.
    ///
    /// # Errors
    /// The writer refuses the PCM track.
    pub fn new(
        mut writer: Box<dyn ContainerWriter>,
        encoding: AudioFileEncoding,
        cancel: CancelToken,
    ) -> Result<Self, EncodeError> {
        let output = match encoding {
            AudioFileEncoding::Encoded(encoder, config) => Output::Encoded(Encoded {
                input: EncoderAudioInput::new(
                    config.project_rate,
                    encoder.sample_rate(),
                    config.speakers.channels(),
                    encoder.frame_size(),
                ),
                encoder,
                config,
                track: None,
                queued: VecDeque::new(),
                submitted: 0,
                received: 0,
                finishing: false,
            }),
            AudioFileEncoding::Pcm {
                samples,
                sample_rate,
                speakers,
            } => {
                let (_, plane_order) = alpha2_container::wave_channel_layout(&speakers)?;
                let track = writer.add_track(&pcm_track(samples, sample_rate, speakers))?;
                Output::Pcm(Pcm {
                    samples,
                    speakers,
                    sample_rate,
                    track,
                    plane_order,
                    interleaved: Vec::new(),
                })
            }
        };
        Ok(Self {
            writer: Some(writer),
            output,
            frames: 0,
            cancel,
            stall_limit: DRAIN_STALL,
        })
    }

    #[cfg(test)]
    pub(crate) fn with_stall_limit(mut self, limit: Duration) -> Self {
        self.stall_limit = limit;
        self
    }

    /// The encoder's name; `None` for PCM.
    #[must_use]
    pub fn encoder_name(&self) -> Option<&str> {
        match &self.output {
            Output::Encoded(encoded) => Some(encoded.encoder.name()),
            Output::Pcm(_) => None,
        }
    }

    /// The bits per second the encoder took; `None` for PCM.
    #[must_use]
    pub fn bitrate(&self) -> Option<u32> {
        match &self.output {
            Output::Encoded(encoded) => Some(encoded.encoder.bitrate()),
            Output::Pcm(_) => None,
        }
    }

    /// Project-rate samples per channel taken so far.
    #[must_use]
    pub const fn frames_written(&self) -> u64 {
        self.frames
    }

    fn submit(&mut self, frames: Vec<Vec<Vec<f32>>>) -> Result<(), EncodeError> {
        for frame in frames {
            let length = i64::try_from(frame.first().map_or(0, Vec::len)).unwrap_or(0);
            let mut stall = Stall::new(self.stall_limit);
            loop {
                let Output::Encoded(encoded) = &mut self.output else {
                    return Ok(());
                };
                match encoded.encoder.submit(encoded.submitted, &frame)? {
                    Submit::Accepted => break,
                    Submit::Busy => {
                        if self.cancel.is_cancelled() {
                            return Err(EncodeError::Cancelled);
                        }
                        let received = encoded.received;
                        self.drain(true)?;
                        if stall.turn(self.received() != received) {
                            return Err(EncodeError::Adapter(format!(
                                "the audio encoder accepted no frame for {} s",
                                self.stall_limit.as_secs_f64()
                            )));
                        }
                    }
                }
            }
            if let Output::Encoded(encoded) = &mut self.output {
                encoded.submitted += length;
            }
            self.drain(false)?;
        }
        Ok(())
    }

    const fn received(&self) -> u64 {
        match &self.output {
            Output::Encoded(encoded) => encoded.received,
            Output::Pcm(_) => 0,
        }
    }

    fn drain(&mut self, wait: bool) -> Result<bool, EncodeError> {
        let Output::Encoded(encoded) = &mut self.output else {
            return Ok(true);
        };
        let mut drained = false;
        loop {
            match encoded.encoder.receive(wait)? {
                EncodePoll::Packet(packet) => {
                    encoded.received += 1;
                    encoded.queued.push_back(packet);
                }
                EncodePoll::Pending => break,
                EncodePoll::Drained => {
                    drained = true;
                    break;
                }
            }
        }
        self.flush()?;
        Ok(drained)
    }

    fn flush(&mut self) -> Result<(), EncodeError> {
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| EncodeError::Adapter("the output is already finished".into()))?;
        let Output::Encoded(encoded) = &mut self.output else {
            return Ok(());
        };
        let track = if let Some(track) = encoded.track {
            track
        } else {
            let Some(private) = encoded.encoder.codec_private() else {
                return Ok(());
            };
            let track = writer.add_track(&encoded_track(encoded, private))?;
            encoded.track = Some(track);
            track
        };
        let priming = i64::from(encoded.encoder.priming());
        let frame = i64::try_from(encoded.encoder.frame_size()).unwrap_or(i64::MAX);
        let end = encoded.submitted;
        while let Some(packet) = encoded.queued.front() {
            let start = packet.pts - priming;
            if !encoded.finishing && start + frame > end {
                break;
            }
            let Some(packet) = encoded.queued.pop_front() else {
                break;
            };
            if start >= end {
                continue;
            }
            writer.write(Packet {
                track,
                pts: start,
                dts: packet.dts - priming,
                duration: (end - start).clamp(1, frame),
                keyframe: true,
                data: packet.data,
                discard: (0, 0),
            })?;
        }
        Ok(())
    }

    fn write_pcm(&mut self, block: &AudioBlock) -> Result<(), EncodeError> {
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| EncodeError::Adapter("the output is already finished".into()))?;
        let Output::Pcm(pcm) = &mut self.output else {
            return Ok(());
        };
        if block.sample_rate != pcm.sample_rate || block.speakers != pcm.speakers {
            return Err(EncodeError::Adapter("audio block format changed".into()));
        }
        let frames = block.channels.first().map_or(0, Vec::len);
        if block.channels.iter().any(|channel| channel.len() != frames) {
            return Err(EncodeError::Adapter("audio channel lengths differ".into()));
        }
        if u64::try_from(block.start_sample).ok() != Some(self.frames) {
            return Err(EncodeError::InvalidTimestamp);
        }
        pcm.interleaved.clear();
        let planes = block.channels.iter().map(Vec::as_slice).collect::<Vec<_>>();
        pcm.samples
            .interleave(&planes, &pcm.plane_order, frames, &mut pcm.interleaved);
        let pts = i64::try_from(self.frames).map_err(|_| EncodeError::InvalidTimestamp)?;
        let duration = i64::try_from(frames).map_err(|_| EncodeError::InvalidTimestamp)?;
        writer.write(Packet {
            track: pcm.track,
            pts,
            dts: pts,
            duration,
            keyframe: true,
            data: bytes::Bytes::copy_from_slice(&pcm.interleaved),
            discard: (0, 0),
        })?;
        Ok(())
    }

    /// Ends the input, drains the encoder and closes the output.
    ///
    /// # Errors
    /// An encoder or writer failure; an encoder that gives no packet for 10 s while draining or
    /// never published its configuration.
    pub fn finish(mut self) -> Result<(), EncodeError> {
        if let Output::Encoded(encoded) = &mut self.output {
            let tail = encoded.input.finish();
            self.submit(tail)?;
        }
        if let Output::Encoded(encoded) = &mut self.output {
            encoded.encoder.finish_input()?;
            let mut stall = Stall::new(self.stall_limit);
            loop {
                let received = self.received();
                if self.drain(true)? {
                    break;
                }
                if stall.turn(self.received() != received) {
                    return Err(EncodeError::Adapter(format!(
                        "the audio encoder gave no packet for {} s while draining",
                        self.stall_limit.as_secs_f64()
                    )));
                }
            }
        }
        if let Output::Encoded(encoded) = &mut self.output {
            encoded.finishing = true;
        }
        self.flush()?;
        if let Output::Encoded(Encoded { track: None, .. }) = self.output {
            return Err(EncodeError::Adapter(
                "the audio encoder published no configuration".into(),
            ));
        }
        let writer = self
            .writer
            .take()
            .ok_or_else(|| EncodeError::Adapter("the output is already finished".into()))?;
        writer.finish().map_err(EncodeError::from)
    }
}

fn pcm_track(samples: PcmSampleFormat, sample_rate: u32, speakers: SpeakerLayout) -> TrackInfo {
    TrackInfo {
        id: TrackId(0),
        kind: TrackKind::Audio,
        timescale: sample_rate,
        duration: None,
        language: None,
        title: None,
        default: true,
        enabled: true,
        video: None,
        audio: Some(AudioTrack {
            codec: AudioCodec::Pcm(PcmFormat {
                bits: samples.bits(),
                float: samples == PcmSampleFormat::F32,
                big_endian: false,
                signed: true,
            }),
            codec_private: bytes::Bytes::new(),
            sample_rate,
            channels: u32::try_from(speakers.channels()).unwrap_or(u32::MAX),
            speakers: Some(speakers),
            bits_per_sample: Some(samples.bits()),
            priming: 0,
            seek_preroll: None,
        }),
    }
}

fn encoded_track(output: &Encoded, private: bytes::Bytes) -> TrackInfo {
    let encoder = &output.encoder;
    TrackInfo {
        id: TrackId(0),
        kind: TrackKind::Audio,
        timescale: encoder.sample_rate(),
        duration: None,
        language: None,
        title: None,
        default: true,
        enabled: true,
        video: None,
        audio: Some(AudioTrack {
            codec: container_audio_codec(output.config.codec),
            codec_private: private,
            sample_rate: encoder.sample_rate(),
            channels: u32::try_from(output.config.speakers.channels()).unwrap_or(u32::MAX),
            speakers: Some(output.config.speakers),
            bits_per_sample: None,
            priming: encoder.priming(),
            seek_preroll: None,
        }),
    }
}

impl AudioBlockSink for AudioFileSink {
    fn write_audio(&mut self, block: &AudioBlock, cancel: &CancelToken) -> Result<(), EncodeError> {
        if cancel.is_cancelled() {
            return Err(EncodeError::Cancelled);
        }
        let frames = block.channels.first().map_or(0, Vec::len);
        match &mut self.output {
            Output::Pcm(_) => self.write_pcm(block)?,
            Output::Encoded(encoded) => {
                let ready = encoded.input.push(block)?;
                self.submit(ready)?;
            }
        }
        self.frames = self
            .frames
            .saturating_add(u64::try_from(frames).unwrap_or(u64::MAX));
        Ok(())
    }

    fn finish_audio(&mut self, _cancel: &CancelToken) -> Result<(), EncodeError> {
        Ok(())
    }

    fn abort_audio(&mut self) -> Result<(), EncodeError> {
        self.writer = None;
        Ok(())
    }
}

#[cfg(test)]
#[path = "audio_file_tests.rs"]
mod tests;
