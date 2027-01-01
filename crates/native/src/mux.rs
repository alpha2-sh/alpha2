//! The transactional output file GPU-resident and packet-copy exports mux into.
//!
//! Video packets come from a hardware encoder or a packet copy; audio is encoded on its own thread
//! or copied. Only a successful [`Muxer::close`] renames the partial file into place.

use std::collections::VecDeque;

use alpha2_ffmpeg_bridge::OutputFile;
use alpha2_media::{CancelToken, Container, EncodeError};
use alpha2_time::{FrameRate, MediaTime};
use rsmpeg::avcodec::{AVCodecContext, AVCodecParameters, AVPacket};
use rsmpeg::avutil::{AVRational, av_rescale_q, ra};
use rsmpeg::ffi;

use crate::audio_input::{
    AudioStreamConfig, EncoderAudioInput, OpenedAudioEncoder, open_audio_encoder,
};
use crate::convert::{encode_adapter_error, encode_adapter_error_at, tick_base};
use crate::encode::{
    AudioCommand, AudioEncodeThread, AudioEncoderConfig, EncodeStageTimings, QueuedPacket,
    spawn_audio_encoder, timed,
};
use crate::partial::{OutputTarget, PartialOutput, PublishReport, SeekNeed};

pub(crate) struct VideoStream {
    /// Codec parameters, sample description included.
    pub(crate) parameters: AVCodecParameters,
    pub(crate) time_base: AVRational,
    /// The parameters came from another file, whose codec tag may not suit this container.
    pub(crate) copied: bool,
    pub(crate) frame_rate: Option<FrameRate>,
}

pub(crate) enum AudioStream {
    /// Encoded here, from audio blocks.
    Encode(AudioStreamConfig),
    /// Packets copied from another file.
    Copy {
        parameters: AVCodecParameters,
        time_base: AVRational,
        codec_delay: MediaTime,
    },
}

pub(crate) struct AudioTrack {
    pub(crate) stream: AudioStream,
    pub(crate) tags: Option<TrackTags>,
}

impl From<AudioStream> for AudioTrack {
    fn from(stream: AudioStream) -> Self {
        Self { stream, tags: None }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TrackTags {
    pub(crate) title: Option<String>,
    pub(crate) language: Option<String>,
    pub(crate) default: bool,
}

enum MuxedAudioTrack {
    Encoded(Box<MuxedAudio>),
    Copied {
        stream_index: i32,
        source_time_base: AVRational,
        stream_time_base: AVRational,
    },
}

/// A transactional output with one video stream and its audio streams.
pub(crate) struct Muxer {
    format: Option<OutputFile>,
    /// The partial file `format` writes. Declared after `format`, which closes first.
    partial: PartialOutput,
    published: Option<PublishReport>,
    stream_index: i32,
    /// The container's video time base; the encoder's until a deferred header is written.
    stream_time_base: AVRational,
    complete: bool,
    audio: Vec<MuxedAudioTrack>,
    /// The header [`Self::open_deferred`] holds back until the first video
    /// packet; `None` once written.
    pending_header: Option<PendingHeader>,
    /// The parameter sets a deferred header was written with, which every repeated set must equal.
    parameter_sets: Option<Vec<u8>>,
}

struct MuxedAudio {
    thread: AudioEncodeThread,
    input: EncoderAudioInput,
    stream_index: i32,
    packets: VecDeque<QueuedPacket>,
    thread_time_base: AVRational,
    stream_time_base: AVRational,
}

impl Muxer {
    /// Opens a transactional `container` file beside `path` for an encoder's stream.
    ///
    /// `video` must have opened with global headers, since every export container carries
    /// parameter sets in its header.
    ///
    /// # Errors
    /// As [`Self::open_streams`].
    // Used by the Vulkan and VideoToolbox backends; D3D12VA uses [`Self::open_deferred`].
    #[cfg_attr(
        not(all(feature = "hwencode", any(target_os = "linux", target_os = "macos"))),
        allow(dead_code)
    )]
    pub(crate) fn open(
        path: impl Into<OutputTarget>,
        container: Container,
        video: &AVCodecContext,
        video_time_base: AVRational,
        audio: Option<AudioStreamConfig>,
    ) -> Result<Self, EncodeError> {
        Self::open_streams(
            path,
            container,
            VideoStream {
                parameters: video.extract_codecpar(),
                time_base: video_time_base,
                copied: false,
                frame_rate: encoder_rate(video),
            },
            audio.map(AudioStream::Encode),
        )
    }

    /// Opens a transactional `container` file beside `path` and writes its header.
    ///
    /// # Errors
    /// Returns an adapter failure for an existing output, a partial a running export holds, a
    /// codec the container does not offer, or a muxer that cannot be created.
    pub(crate) fn open_streams(
        path: impl Into<OutputTarget>,
        container: Container,
        video: VideoStream,
        audio: Option<AudioStream>,
    ) -> Result<Self, EncodeError> {
        let partial = PartialOutput::claim(&path.into(), SeekNeed::Required)?;
        let audio = audio.into_iter().map(AudioTrack::from).collect();
        Self::open_claimed(partial, container, video, audio)
    }

    /// [`Self::open_streams`] on an output the caller has claimed, with any number of audio streams.
    ///
    /// # Errors
    /// As [`Self::open_streams`], short of the claim.
    pub(crate) fn open_claimed(
        partial: PartialOutput,
        container: Container,
        video: VideoStream,
        audio: Vec<AudioTrack>,
    ) -> Result<Self, EncodeError> {
        let mut unwritten = Unwritten::open(partial, container, video, audio)?;
        unwritten
            .format
            .write_header(&mut crate::convert::muxer_header_options(container))
            .map_err(encode_adapter_error)?;
        unwritten.start(None)
    }

    /// Opens a transactional `container` file beside `path` for an encoder that writes parameter
    /// sets in-band, behind an [`EncodedVideoFilter`](crate::bitstream::EncodedVideoFilter).
    ///
    /// The partial file exists from here, so later failures are the export's. The header waits
    /// for the first video packet's `AV_PKT_DATA_NEW_EXTRADATA`, since the encoder has no
    /// parameter sets before its first picture; audio packets wait in order meanwhile, so
    /// interleaving matches [`Self::open`].
    ///
    /// # Errors
    /// As [`Self::open_streams`], short of the header.
    // Used by the D3D12VA and Vulkan HEVC backends (Windows and Linux only) and the tests.
    #[cfg_attr(
        not(any(
            test,
            all(feature = "hwencode", any(target_os = "windows", target_os = "linux"))
        )),
        allow(dead_code)
    )]
    pub(crate) fn open_deferred(
        path: impl Into<OutputTarget>,
        container: Container,
        video: &AVCodecContext,
        video_time_base: AVRational,
        audio: Option<AudioStreamConfig>,
    ) -> Result<Self, EncodeError> {
        let unwritten = Unwritten::open(
            PartialOutput::claim(&path.into(), SeekNeed::Required)?,
            container,
            VideoStream {
                parameters: video.extract_codecpar(),
                time_base: video_time_base,
                copied: false,
                frame_rate: encoder_rate(video),
            },
            audio
                .map(|config| AudioStream::Encode(config).into())
                .into_iter()
                .collect(),
        )?;
        unwritten.start(Some(PendingHeader { container }))
    }

    /// Writes a deferred header with `packet`'s parameter sets as sample description,
    /// removing them from the packet.
    fn write_deferred_header(&mut self, packet: &mut AVPacket) -> Result<(), EncodeError> {
        let Some(pending) = self.pending_header.as_ref() else {
            return Ok(());
        };
        let parameter_sets =
            alpha2_ffmpeg_bridge::take_packet_side_data(packet, ffi::AV_PKT_DATA_NEW_EXTRADATA)
                .filter(|sets| !sets.is_empty())
                .map(|sets| distinct_parameter_sets(&sets))
                .ok_or_else(|| {
                    EncodeError::Adapter(
                        "the encoder's first packet carried no parameter sets for the header"
                            .into(),
                    )
                })?;
        let container = pending.container;
        let format = self
            .format
            .as_mut()
            .ok_or_else(|| EncodeError::Adapter("muxer is already closed".into()))?;
        alpha2_ffmpeg_bridge::set_output_stream_extradata(
            format,
            usize::try_from(self.stream_index).unwrap_or(0),
            &parameter_sets,
        )
        .map_err(|error| encode_adapter_error_at("storing the parameter sets", error))?;
        crate::encode::beat_encode_call();
        format
            .write_header(&mut crate::convert::muxer_header_options(container))
            .map_err(encode_adapter_error)?;
        self.stream_time_base =
            format.streams()[usize::try_from(self.stream_index).unwrap_or(0)].time_base;
        for track in &mut self.audio {
            if let MuxedAudioTrack::Encoded(audio) = track {
                audio.stream_time_base =
                    format.streams()[usize::try_from(audio.stream_index).unwrap_or(0)].time_base;
            }
        }
        self.pending_header = None;
        self.parameter_sets = Some(parameter_sets);
        Ok(())
    }

    /// Writes one packet of the audio stream `track`, a copied one, in its opening time base.
    ///
    /// # Errors
    /// Returns an adapter failure when that stream is not a copied one, the muxer is closed, or
    /// the write fails.
    pub(crate) fn write_copied_audio(
        &mut self,
        track: usize,
        packet: &mut AVPacket,
    ) -> Result<(), EncodeError> {
        self.write_copied_audio_packet(track, packet)
            .map_err(|error| self.partial.explain(error))
    }

    fn write_copied_audio_packet(
        &mut self,
        track: usize,
        packet: &mut AVPacket,
    ) -> Result<(), EncodeError> {
        let Some(&MuxedAudioTrack::Copied {
            stream_index,
            source_time_base,
            stream_time_base,
        }) = self.audio.get(track)
        else {
            return Err(EncodeError::Adapter("this output copies no audio".into()));
        };
        packet.set_stream_index(stream_index);
        packet.rescale_ts(source_time_base, stream_time_base);
        let bytes = u64::try_from(packet.size).unwrap_or(0);
        self.format
            .as_mut()
            .ok_or_else(|| EncodeError::Adapter("muxer is already closed".into()))?
            .interleaved_write_frame(packet)
            .map_err(|error| encode_adapter_error_at("packet write failed", error))?;
        self.partial.wrote(bytes)
    }

    /// Writes one encoder video packet, in `encoder_time_base`.
    ///
    /// Behind a deferred header, the first packet's parameter sets become the sample description
    /// and later repeats are stripped.
    ///
    /// # Errors
    /// Returns an adapter failure when the muxer is closed or the write fails, and
    /// behind a deferred header when the first packet has no parameter sets or a
    /// later one has different ones.
    pub(crate) fn write_video(
        &mut self,
        packet: &mut AVPacket,
        encoder_time_base: AVRational,
        stages: &mut EncodeStageTimings,
    ) -> Result<(), EncodeError> {
        timed(&mut stages.video_mux_write, || {
            self.write_video_packet(packet, encoder_time_base)
        })
        .map_err(|error| self.partial.explain(error))
    }

    fn write_video_packet(
        &mut self,
        packet: &mut AVPacket,
        encoder_time_base: AVRational,
    ) -> Result<(), EncodeError> {
        if self.pending_header.is_some() {
            self.write_deferred_header(packet)?;
        } else if let Some(header) = self.parameter_sets.as_deref() {
            let repeated =
                alpha2_ffmpeg_bridge::take_packet_side_data(packet, ffi::AV_PKT_DATA_NEW_EXTRADATA);
            // Parameter sets live outside the bitstream, so a picture coded against other sets
            // would decode against the header's.
            if repeated.is_some_and(|sets| distinct_parameter_sets(&sets) != header) {
                return Err(EncodeError::Adapter(
                    "the encoder changed its parameter sets mid-stream, which one stream \
                     header cannot carry"
                        .into(),
                ));
            }
        }
        packet.set_stream_index(self.stream_index);
        // A hardware encoder's time base is the frame period.
        fill_frame_duration(packet, 1);
        packet.rescale_ts(encoder_time_base, self.stream_time_base);
        let bytes = u64::try_from(packet.size).unwrap_or(0);
        self.format
            .as_mut()
            .ok_or_else(|| EncodeError::Adapter("muxer is already closed".into()))?
            .interleaved_write_frame(packet)
            .map_err(|error| encode_adapter_error_at("packet write failed", error))?;
        self.partial.wrote(bytes)
    }

    /// Buffers one block of the audio stream `track` and hands every whole encoder frame to its
    /// thread.
    ///
    /// # Errors
    /// Returns an adapter failure for a format change, a non-monotonic block, or a codec failure
    /// the thread already reported.
    pub(crate) fn write_audio(
        &mut self,
        track: usize,
        block: &alpha2_media::AudioBlock,
        stages: &mut EncodeStageTimings,
    ) -> Result<(), EncodeError> {
        let Some(MuxedAudioTrack::Encoded(state)) = self.audio.get_mut(track) else {
            return Err(EncodeError::Adapter(
                "this output encodes no audio stream".into(),
            ));
        };
        let frames = state.input.push(block)?;
        let covered = state.input.received_ticks();
        for frame in frames {
            state.thread.send(AudioCommand::Block(frame, covered))?;
        }
        // Drain here too: an audio-only stretch has no video packet to trigger it.
        self.write_ready_audio(false, stages)
    }

    /// Hands over the tail of every encoded audio stream, lets the threads flush, and waits, so
    /// every audio packet exists before the final interleave.
    ///
    /// # Errors
    /// Returns an audio thread's failure.
    pub(crate) fn finish_audio(&mut self) -> Result<(), EncodeError> {
        for state in encoded(&mut self.audio) {
            let covered = state.input.received_ticks();
            for frame in state.input.finish() {
                state.thread.send(AudioCommand::Block(frame, covered))?;
            }
            state.thread.send(AudioCommand::Finish(covered))?;
            state.thread.shutdown();
            if let Some(error) = state.thread.lock().failure.clone() {
                return Err(EncodeError::Adapter(error));
            }
        }
        Ok(())
    }

    /// Collects what the audio threads have produced and writes it.
    ///
    /// `av_interleaved_write_frame` already orders the streams by DTS. `flushing` only reports
    /// the thread's failure sooner.
    ///
    /// # Errors
    /// Returns the audio thread's failure or a failed write.
    pub(crate) fn write_ready_audio(
        &mut self,
        flushing: bool,
        stages: &mut EncodeStageTimings,
    ) -> Result<(), EncodeError> {
        self.write_ready_audio_packets(flushing, stages)
            .map_err(|error| self.partial.explain(error))
    }

    fn write_ready_audio_packets(
        &mut self,
        flushing: bool,
        stages: &mut EncodeStageTimings,
    ) -> Result<(), EncodeError> {
        for audio in encoded(&mut self.audio) {
            {
                let mut state = audio.thread.lock();
                if let Some(error) = state.failure.clone() {
                    return Err(EncodeError::Adapter(error));
                }
                if flushing && !state.finished {
                    return Err(EncodeError::Adapter(
                        "audio encoder stopped before it finished".into(),
                    ));
                }
                audio.packets.extend(state.packets.drain(..));
            }
            // Nothing can be written before the header; the packets wait in order.
            if self.pending_header.is_some() {
                continue;
            }
            let (from, to) = (audio.thread_time_base, audio.stream_time_base);
            while let Some(mut queued) = audio.packets.pop_front() {
                if (from.num, from.den) != (to.num, to.den) {
                    queued.packet.rescale_ts(from, to);
                }
                let format = self
                    .format
                    .as_mut()
                    .ok_or_else(|| EncodeError::Adapter("muxer is already closed".into()))?;
                let bytes = u64::try_from(queued.packet.size).unwrap_or(0);
                timed(&mut stages.audio_mux_write, || {
                    format
                        .interleaved_write_frame(&mut queued.packet)
                        .map_err(|error| encode_adapter_error_at("packet write failed", error))?;
                    self.partial.wrote(bytes)
                })?;
            }
        }
        Ok(())
    }

    /// The codec timings of the audio thread of a hardware encode, which has one audio stream at
    /// most, merged into `stages`.
    // Used by the hardware-encode backends.
    #[cfg_attr(
        not(all(
            feature = "hwencode",
            any(target_os = "linux", target_os = "macos", target_os = "windows")
        )),
        allow(dead_code)
    )]
    pub(crate) fn with_audio_timings(&self, stages: EncodeStageTimings) -> EncodeStageTimings {
        let Some(MuxedAudioTrack::Encoded(audio)) = self.audio.first() else {
            return stages;
        };
        let thread = audio.thread.lock().stages;
        EncodeStageTimings {
            audio_send_frame: thread.audio_send_frame,
            audio_receive_packet: thread.audio_receive_packet,
            ..stages
        }
    }

    /// Writes the trailer, closes the file and publishes it ([`PartialOutput::finish`]).
    ///
    /// # Errors
    /// Returns an adapter failure when the trailer or close fails, or when a deferred header was
    /// never written (no video packet); the partial then goes. A failed publish keeps the finished
    /// file ([`EncodeError::Publish`]); `cancel` stopping its retries removes it.
    pub(crate) fn close(&mut self, cancel: &CancelToken) -> Result<(), EncodeError> {
        match self.close_format(cancel) {
            Err(EncodeError::Cancelled) => {
                return Err(crate::partial::cancelled_after_discard(
                    self.partial.discard(),
                ));
            }
            closed => closed.map_err(|error| self.partial.explain(error))?,
        }
        self.published = Some(self.partial.finish(cancel)?);
        self.complete = true;
        Ok(())
    }

    pub(crate) fn publish_report(&self) -> Option<PublishReport> {
        self.published
    }

    fn close_format(&mut self, cancel: &CancelToken) -> Result<(), EncodeError> {
        if self.pending_header.is_some() {
            return Err(EncodeError::Adapter(
                "the encoder produced no parameter sets: no video packet reached the header".into(),
            ));
        }
        crate::partial::close_muxer(&mut self.format, &mut self.partial, cancel)
    }

    /// Discards a partial output without writing a trailer, removing the partial file.
    pub(crate) fn abort(&mut self) {
        // Stop the audio threads first so nothing is queued against a closed output.
        for state in encoded(&mut self.audio) {
            state.thread.shutdown();
        }
        if !self.complete {
            drop(self.format.take());
            let _ = self.partial.discard();
        }
    }
}

impl Drop for Muxer {
    fn drop(&mut self) {
        self.abort();
    }
}

fn encoded(audio: &mut [MuxedAudioTrack]) -> impl Iterator<Item = &mut MuxedAudio> {
    audio.iter_mut().filter_map(|track| match track {
        MuxedAudioTrack::Encoded(audio) => Some(&mut **audio),
        MuxedAudioTrack::Copied { .. } => None,
    })
}

/// A transactional output whose streams exist but whose header is not written yet.
struct Unwritten {
    /// Declared before `partial` so a failed header closes the file before the partial is removed
    /// (Windows cannot remove an open file).
    format: OutputFile,
    partial: PartialOutput,
    stream_index: i32,
    stream_time_base: AVRational,
    audio: Vec<UnwrittenAudio>,
}

struct UnwrittenAudio {
    stream_index: i32,
    source: UnwrittenSound,
}

enum UnwrittenSound {
    Encoded {
        encoder: Box<OpenedAudioEncoder>,
        states_aac_padding: bool,
    },
    Copied(AVRational),
}

impl Unwritten {
    /// Opens the muxer on `partial` and adds the streams.
    ///
    /// # Errors
    /// As [`Muxer::open_streams`], short of the header.
    fn open(
        partial: PartialOutput,
        container: Container,
        video: VideoStream,
        audio: Vec<AudioTrack>,
    ) -> Result<Self, EncodeError> {
        let mut format = crate::partial::open_muxer(&partial, container)?;
        let global_header =
            format.oformat().flags & i32::try_from(ffi::AVFMT_GLOBALHEADER).unwrap_or(0) != 0;
        // Parameter sets exist only in the header, so a container without global headers would get
        // an undecodable stream. Every export container has them; this guards the muxer table.
        if !global_header {
            return Err(EncodeError::Adapter(format!(
                "the muxer for {container} has no global header"
            )));
        }
        let stream_index;
        let stream_time_base = video.time_base;
        {
            let mut stream = format.new_stream();
            stream.set_time_base(video.time_base);
            if let Some(rate) = video.frame_rate {
                state_frame_rate(&mut stream, container, rate);
            }
            let (codec_id, tag) = (video.parameters.codec_id, video.parameters.codec_tag);
            stream.set_codecpar(video.parameters);
            // Another container's tag need not suit this one; in MP4 and MOV HEVC is `hvc1`
            // unless a copy says otherwise.
            alpha2_ffmpeg_bridge::set_stream_codec_tag(
                &mut stream,
                crate::convert::container_codec_tag(container, codec_id, tag, video.copied),
            );
            stream_index = stream.index;
        }
        let audio = audio
            .into_iter()
            .map(|track| UnwrittenAudio::open(&mut format, container, track))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            format,
            partial,
            stream_index,
            stream_time_base,
            audio,
        })
    }

    fn start(self, pending_header: Option<PendingHeader>) -> Result<Muxer, EncodeError> {
        // Bound after `partial`, so `format` drops first if a thread cannot start.
        let Self {
            partial,
            format,
            stream_index,
            stream_time_base,
            audio,
        } = self;
        let written = pending_header.is_none();
        let time_base = |index: i32, opening: AVRational| {
            if written {
                format.streams()[usize::try_from(index).unwrap_or(0)].time_base
            } else {
                opening
            }
        };
        let stream_time_base = time_base(stream_index, stream_time_base);
        let audio = audio
            .into_iter()
            .map(|track| track.start(&time_base))
            .collect::<Result<_, _>>()?;
        Ok(Muxer {
            format: Some(format),
            partial,
            published: None,
            stream_index,
            stream_time_base,
            complete: false,
            audio,
            pending_header,
            parameter_sets: None,
        })
    }
}

impl UnwrittenAudio {
    fn open(
        format: &mut OutputFile,
        container: Container,
        AudioTrack { stream, tags }: AudioTrack,
    ) -> Result<Self, EncodeError> {
        let (source, mut stream) = match stream {
            AudioStream::Encode(config) => {
                if !container.offers_audio(config.codec.model()) {
                    return Err(EncodeError::Adapter(format!(
                        "{container} does not offer audio codec {}",
                        config.codec.as_str()
                    )));
                }
                let opened = open_audio_encoder(config, true)?;
                let mut stream = format.new_stream();
                stream.set_time_base(opened.encoder_time_base);
                stream.set_codecpar(opened.encoder.extract_codecpar());
                let source = UnwrittenSound::Encoded {
                    encoder: Box::new(opened),
                    states_aac_padding: container == Container::Mkv,
                };
                (source, stream)
            }
            AudioStream::Copy {
                parameters,
                time_base,
                codec_delay,
            } => {
                let mut stream = format.new_stream();
                stream.set_time_base(time_base);
                let (codec_id, tag) = (parameters.codec_id, parameters.codec_tag);
                let sample_rate = parameters.sample_rate.max(1);
                stream.set_codecpar(parameters);
                alpha2_ffmpeg_bridge::set_stream_codec_tag(
                    &mut stream,
                    crate::convert::container_codec_tag(container, codec_id, tag, true),
                );
                if codec_delay > MediaTime::ZERO {
                    let samples =
                        av_rescale_q(codec_delay.ticks(), tick_base(), ra(1, sample_rate));
                    alpha2_ffmpeg_bridge::set_stream_initial_padding(
                        &mut stream,
                        i32::try_from(samples).unwrap_or(i32::MAX),
                    );
                }
                (UnwrittenSound::Copied(time_base), stream)
            }
        };
        if let Some(tags) = tags {
            alpha2_ffmpeg_bridge::set_stream_tags(
                &mut stream,
                &[
                    (c"title", tags.title.as_deref()),
                    (c"language", tags.language.as_deref()),
                ],
                tags.default,
            );
        }
        Ok(Self {
            stream_index: stream.index,
            source,
        })
    }

    fn start(
        self,
        time_base: &impl Fn(i32, AVRational) -> AVRational,
    ) -> Result<MuxedAudioTrack, EncodeError> {
        let stream_index = self.stream_index;
        match self.source {
            UnwrittenSound::Encoded {
                encoder: opened,
                states_aac_padding,
            } => {
                let stream_time_base = time_base(stream_index, opened.encoder_time_base);
                Ok(MuxedAudioTrack::Encoded(Box::new(MuxedAudio {
                    input: opened.input,
                    thread: spawn_audio_encoder(AudioEncoderConfig {
                        encoder: opened.encoder,
                        stream_index,
                        encoder_time_base: opened.encoder_time_base,
                        stream_time_base,
                        sample_rate: opened.encoder_rate,
                        sample_format: opened.sample_format,
                        states_aac_padding,
                    })?,
                    stream_index,
                    packets: VecDeque::new(),
                    thread_time_base: stream_time_base,
                    stream_time_base,
                })))
            }
            UnwrittenSound::Copied(source_time_base) => Ok(MuxedAudioTrack::Copied {
                stream_index,
                source_time_base,
                stream_time_base: time_base(stream_index, source_time_base),
            }),
        }
    }
}

/// What a deferred header ([`Muxer::open_deferred`]) still needs.
struct PendingHeader {
    container: Container,
}

/// Parameter sets as a sample description takes them: for Annex B (H.264, HEVC) each distinct NAL
/// unit once, in first-seen order, behind a four-byte start code; otherwise (AV1) unchanged.
///
/// Encoders may repeat a set within an access unit, and `extract_extradata` passes every copy, so
/// comparing as unit sets tells a repeat from a change.
fn distinct_parameter_sets(sets: &[u8]) -> Vec<u8> {
    if !(sets.starts_with(&[0, 0, 1]) || sets.starts_with(&[0, 0, 0, 1])) {
        return sets.to_vec();
    }
    let mut starts = Vec::new();
    let mut at = 0;
    while at + 3 <= sets.len() {
        if sets[at..at + 3] == [0, 0, 1] {
            starts.push(at + 3);
            at += 3;
        } else {
            at += 1;
        }
    }
    let mut units: Vec<&[u8]> = Vec::new();
    for (index, &start) in starts.iter().enumerate() {
        let end = starts.get(index + 1).map_or(sets.len(), |next| next - 3);
        // A four-byte start code's leading zero, or trailing padding, belongs to no unit.
        let mut unit = &sets[start..end];
        while let [rest @ .., 0] = unit {
            unit = rest;
        }
        if !unit.is_empty() && !units.contains(&unit) {
            units.push(unit);
        }
    }
    units
        .into_iter()
        .flat_map(|unit| [&[0, 0, 0, 1][..], unit])
        .flatten()
        .copied()
        .collect()
}

fn encoder_rate(video: &AVCodecContext) -> Option<FrameRate> {
    let rate = video.framerate;
    FrameRate::new(u32::try_from(rate.num).ok()?, u32::try_from(rate.den).ok()?).ok()
}

pub(crate) fn state_frame_rate(
    stream: &mut rsmpeg::avformat::AVStreamMut<'_>,
    container: Container,
    rate: FrameRate,
) {
    if let (Container::Mkv | Container::Webm, Ok(num), Ok(den)) = (
        container,
        i32::try_from(rate.numerator()),
        i32::try_from(rate.denominator()),
    ) {
        stream.set_avg_frame_rate(ra(num, den));
    }
}

/// Gives a video packet with no duration one frame (`frame_units` of its time base).
///
/// `FFmpeg` clears frame durations unless the encoder opened with
/// `AV_CODEC_FLAG_FRAME_DURATION`, and the MP4 muxer takes the last sample's duration from the
/// last packet, so without this the track is a frame short.
pub(crate) fn fill_frame_duration(packet: &mut AVPacket, frame_units: i64) {
    if packet.duration == 0 {
        packet.set_duration(frame_units);
    }
}

/// Units of `time_base` per frame at `rate`, rounded to nearest and at least one.
pub(crate) fn frame_units(rate: alpha2_time::FrameRate, time_base: AVRational) -> i64 {
    rsmpeg::avutil::av_rescale_q(
        1,
        rsmpeg::avutil::ra(
            i32::try_from(rate.denominator()).unwrap_or(1),
            i32::try_from(rate.numerator()).unwrap_or(i32::MAX),
        ),
        time_base,
    )
    .max(1)
}
