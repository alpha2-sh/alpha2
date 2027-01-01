use std::sync::Arc;

use alpha2_container::AudioCodec;
use alpha2_host_media::audio_stream::{AudioStream, WithPcm};
use alpha2_host_media::remote::SourceLocation;
use alpha2_host_media::watched::{ReadFailure, Watched};
use alpha2_media::{
    CancelToken, DecodeError, DecodeEvent, DecodeRequest, DecodeResult, Decoder, SpeakerLayout,
    StreamInfo,
};
use alpha2_time::MediaTime;

use crate::audio_backend::FfmpegAudio;
use crate::decode::{FfmpegAudioDecoder, ProbedSound, read_failure};
use crate::recovery::{DecodeDiagnostics, DecodePolicy};
use crate::sound_parts::bytes;

/// Streaming audio decoder normalized to project-rate planar `f32`, over `FFmpeg`'s decoders.
///
/// Blocks keep the stream's channel order ([`Self::speakers`]). The source timeline places every
/// frame by its timestamp and `alpha2_audio::Resampler` (shared with the browser host) brings it to
/// the project rate. Ogg and FLAC files, and MP4 and MOV sound of several sample descriptions or
/// edits, are read by `alpha2-container`, every other file by `FFmpeg`'s demuxer.
pub struct NativeAudioDecoder(Reader);

enum Reader {
    Ffmpeg(Box<FfmpegAudioDecoder>),
    Container(Box<ContainerAudio>),
}

struct ContainerAudio {
    stream: AudioStream,
    reads: ReadFailure,
    streams: Vec<StreamInfo>,
    speakers_assumed: bool,
    stated_end: Option<MediaTime>,
}

impl ContainerAudio {
    fn open(sound: &ProbedSound, project_rate: u32) -> Result<Self, DecodeError> {
        let (reads, opened) = {
            let bytes = bytes(&sound.source).map_err(|error| read_failure(&error))?;
            let (watched, reads) = Watched::new(bytes, &CancelToken::default());
            let opened = alpha2_container::open_source(Box::new(watched))
                .map_err(DecodeError::from)
                .and_then(|reader| {
                    let track = sound.joined.as_ref().map_or(Ok(0), |joined| {
                        reader
                            .tracks()
                            .iter()
                            .position(|track| track.id == joined.track)
                            .ok_or_else(|| DecodeError::Adapter("the sound track is gone".into()))
                    })?;
                    AudioStream::open(
                        reader,
                        track,
                        Arc::new(WithPcm(FfmpegAudio)),
                        project_rate,
                        DecodePolicy::default(),
                    )
                });
            (reads, opened)
        };
        if let Some(error) = reads.take() {
            return Err(read_failure(&error));
        }
        let speakers_assumed = match &sound.joined {
            Some(joined) => {
                joined.widest.speakers.is_none()
                    && matches!(joined.widest.codec, AudioCodec::Pcm(_))
            }
            None => sound.speakers(None)?.1,
        };
        Ok(Self {
            stream: opened?,
            reads,
            streams: sound.probe.streams.clone(),
            speakers_assumed,
            stated_end: sound
                .joined
                .as_ref()
                .and_then(|joined| joined.end)
                .or_else(|| sound.stated_end()),
        })
    }

    fn watched<T>(
        &mut self,
        cancel: &CancelToken,
        decode: impl FnOnce(&mut AudioStream) -> Result<T, DecodeError>,
    ) -> Result<T, DecodeError> {
        if cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }
        self.reads.stop_at(cancel);
        let decoded = decode(&mut self.stream);
        let failure = self.reads.take();
        if decoded.is_err() && cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }
        match failure {
            Some(error) => Err(read_failure(&error)),
            None => decoded,
        }
    }
}

impl NativeAudioDecoder {
    /// Decodes the selected audio stream through the linked `FFmpeg` 8 libraries.
    ///
    /// # Errors
    /// Returns a platform-neutral error for invalid rates, missing streams, unsupported layouts,
    /// codec failures, or malformed decoded audio.
    pub fn open(
        source: impl Into<SourceLocation>,
        project_sample_rate: u32,
    ) -> Result<Self, DecodeError> {
        Self::open_stream(source, project_sample_rate, None)
    }

    /// Decodes audio stream `stream`, counted over the file's audio streams in demuxer order
    /// ([`ProbeResult::audio_stream`](crate::ProbeResult::audio_stream)); `None` decodes the
    /// selected one, as [`Self::open`] does.
    ///
    /// # Errors
    /// As [`Self::open`], and `Unsupported` when the file has no such audio stream.
    pub fn open_stream(
        source: impl Into<SourceLocation>,
        project_sample_rate: u32,
        stream: Option<u32>,
    ) -> Result<Self, DecodeError> {
        if project_sample_rate == 0 {
            return Err(DecodeError::OutOfRange);
        }
        let sound = ProbedSound::open(source.into(), stream)?;
        if sound.is_read_by_the_container_reader() {
            match ContainerAudio::open(&sound, project_sample_rate) {
                Err(DecodeError::Unsupported(_)) => {}
                opened => return opened.map(|audio| Self(Reader::Container(Box::new(audio)))),
            }
        }
        FfmpegAudioDecoder::over(sound, project_sample_rate)
            .map(|audio| Self(Reader::Ffmpeg(Box::new(audio))))
    }

    /// Selects strict failure (default) or bounded, reported recovery.
    pub fn set_decode_policy(&mut self, policy: DecodePolicy) {
        match &mut self.0 {
            Reader::Ffmpeg(audio) => audio.set_decode_policy(policy),
            Reader::Container(audio) => audio.stream.set_decode_policy(policy),
        }
    }

    /// Receives each diagnostic before recovery continues, including before errors.
    pub fn set_decode_reporter(
        &mut self,
        reporter: impl Fn(crate::DecodeDiagnostic) + Send + Sync + 'static,
    ) {
        match &mut self.0 {
            Reader::Ffmpeg(audio) => audio.set_decode_reporter(reporter),
            Reader::Container(audio) => audio.stream.set_decode_reporter(reporter),
        }
    }

    /// Cumulative corruption and concealment diagnostics, including seeks.
    #[must_use]
    pub fn decode_diagnostics(&self) -> &DecodeDiagnostics {
        match &self.0 {
            Reader::Ffmpeg(audio) => audio.decode_diagnostics(),
            Reader::Container(audio) => &audio.stream.recovery().diagnostics,
        }
    }

    /// Sets the maximum observable block size returned by `decode_next`.
    ///
    /// # Errors
    /// Returns [`DecodeError::OutOfRange`] for zero frames.
    pub fn set_block_frames(&mut self, frames: usize) -> Result<(), DecodeError> {
        if frames == 0 {
            return Err(DecodeError::OutOfRange);
        }
        match &mut self.0 {
            Reader::Ffmpeg(audio) => audio.block_frames = frames,
            Reader::Container(audio) => audio.stream.set_block_frames(frames),
        }
        Ok(())
    }

    /// Channels of every block this decoder returns: the source's, 1 to
    /// [`MAX_AUDIO_CHANNELS`](alpha2_media::MAX_AUDIO_CHANNELS).
    #[must_use]
    pub fn channels(&self) -> usize {
        self.speakers().channels()
    }

    /// The speaker each plane feeds: the stream's declared layout, or its count's default.
    #[must_use]
    pub fn speakers(&self) -> SpeakerLayout {
        match &self.0 {
            Reader::Ffmpeg(audio) => audio.speakers(),
            Reader::Container(audio) => audio.stream.speakers(),
        }
    }

    /// Whether the stream declares no layout, so [`Self::speakers`] is a default.
    #[must_use]
    pub fn speakers_assumed(&self) -> bool {
        match &self.0 {
            Reader::Ffmpeg(audio) => audio.speakers_assumed(),
            Reader::Container(audio) => audio.speakers_assumed,
        }
    }

    /// Where the container says the selected stream ends on the source's timeline, if it says so. A
    /// length guessed from the bit rate does not count.
    #[must_use]
    pub fn stated_end(&self) -> Option<MediaTime> {
        match &self.0 {
            Reader::Ffmpeg(audio) => audio.stated_end(),
            Reader::Container(audio) => audio.stated_end,
        }
    }

    #[cfg(test)]
    pub(crate) fn ffmpeg(&self) -> &FfmpegAudioDecoder {
        match &self.0 {
            Reader::Ffmpeg(audio) => audio,
            Reader::Container(_) => panic!("read by the container reader"),
        }
    }
}

impl Decoder for NativeAudioDecoder {
    fn streams(&self) -> &[StreamInfo] {
        match &self.0 {
            Reader::Ffmpeg(audio) => audio.streams(),
            Reader::Container(audio) => &audio.streams,
        }
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        match &mut self.0 {
            Reader::Ffmpeg(audio) => audio.flush(),
            Reader::Container(audio) => audio.watched(&CancelToken::default(), Decoder::flush),
        }
    }

    fn seek(
        &mut self,
        request: DecodeRequest,
        cancel: &CancelToken,
    ) -> Result<DecodeResult, DecodeError> {
        match &mut self.0 {
            Reader::Ffmpeg(audio) => audio.seek(request, cancel),
            Reader::Container(audio) => {
                audio.watched(cancel, |stream| Decoder::seek(stream, request, cancel))
            }
        }
    }

    fn decode_next(&mut self, cancel: &CancelToken) -> Result<DecodeEvent, DecodeError> {
        match &mut self.0 {
            Reader::Ffmpeg(audio) => audio.decode_next(cancel),
            Reader::Container(audio) => audio.watched(cancel, |stream| stream.decode_next(cancel)),
        }
    }

    fn cut_end(&self) -> Option<MediaTime> {
        match &self.0 {
            Reader::Ffmpeg(audio) => audio.cut_end(),
            Reader::Container(audio) => audio.stream.cut_end(),
        }
    }
}

#[cfg(feature = "timeline")]
impl alpha2_host_pipeline::audio_windows::WindowedAudioDecoder for NativeAudioDecoder {
    fn channels(&self) -> usize {
        Self::channels(self)
    }

    fn speakers(&self) -> SpeakerLayout {
        Self::speakers(self)
    }
}
