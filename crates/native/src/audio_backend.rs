use alpha2_container::{AudioCodec, AudioTrack, Packet, TrackInfo};
use alpha2_host_media::audio_stream::{AudioBackends, AudioDecodeBackend, AudioPoll, PcmChunk};
use alpha2_host_media::video_stream::{BackendError, Submit};
use alpha2_media::SpeakerLayout;
use rsmpeg::avcodec::{AVCodec, AVCodecContext, AVCodecParameters};
use rsmpeg::avutil::{AVChannelLayout, ra};
use rsmpeg::error::RsmpegError;
use rsmpeg::ffi;
use rsmpeg::swresample::SwrContext;

use crate::decode::{
    allowed_decoder, ffmpeg_layout, frame_planes, layout_speakers, normalize_audio_frame_layout,
};

pub(crate) struct FfmpegAudio;

impl AudioBackends for FfmpegAudio {
    fn open(&self, track: &TrackInfo) -> Result<Box<dyn AudioDecodeBackend>, BackendError> {
        let unsupported = |reason: String| BackendError::Unsupported(reason);
        let audio = track
            .audio
            .as_ref()
            .ok_or_else(|| unsupported("the track is not audio".into()))?;
        let codec = codec_id(audio.codec)
            .and_then(AVCodec::find_decoder)
            .ok_or_else(|| unsupported(format!("no decoder here reads {:?} audio", audio.codec)))?;
        allowed_decoder(&codec).map_err(|error| unsupported(error.to_string()))?;
        let rate = i32::try_from(audio.sample_rate)
            .map_err(|_| unsupported(format!("audio at {} Hz", audio.sample_rate)))?;
        let layout = stream_layout(audio)
            .and_then(|speakers| ffmpeg_layout(&speakers).ok())
            .ok_or_else(|| unsupported(format!("audio with {} channels", audio.channels)))?;

        let mut decoder = AVCodecContext::new(&codec);
        decoder.set_sample_rate(rate);
        let mut owned = AVChannelLayout::from_nb_channels(1);
        owned.copy(&layout);
        decoder.set_ch_layout(owned.into_inner());
        let mut parameters = AVCodecParameters::new();
        parameters.from_context(&decoder);
        alpha2_ffmpeg_bridge::set_codec_parameters_extradata(&mut parameters, &extradata(audio))
            .map_err(failed)?;
        decoder.apply_codecpar(&parameters).map_err(failed)?;
        let units = i32::try_from(track.timescale.max(1))
            .map_err(|_| unsupported(format!("a timescale of {}", track.timescale)))?;
        decoder.set_pkt_timebase(ra(1, units));
        decoder.open(None).map_err(failed)?;
        Ok(Box::new(Session {
            decoder,
            layout,
            converter: None,
        }))
    }
}

struct Session {
    decoder: AVCodecContext,
    layout: AVChannelLayout,
    converter: Option<SwrContext>,
}

impl AudioDecodeBackend for Session {
    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        let mut sent = alpha2_ffmpeg_bridge::packet_from_bytes(&packet.data).map_err(failed)?;
        sent.set_pts(packet.pts);
        sent.set_dts(packet.dts);
        sent.set_duration(packet.duration);
        match self.decoder.send_packet(Some(&sent)) {
            Ok(()) => Ok(Submit::Accepted),
            Err(RsmpegError::DecoderFullError) => Ok(Submit::Busy),
            Err(error) => Err(decode_failure(&error)),
        }
    }

    fn receive(&mut self, _wait: bool) -> Result<AudioPoll, BackendError> {
        let mut frame = match self.decoder.receive_frame() {
            Ok(frame) => frame,
            Err(RsmpegError::DecoderDrainError) => return Ok(AudioPoll::Pending),
            Err(RsmpegError::DecoderFlushedError) => return Ok(AudioPoll::Drained),
            Err(error) => return Err(decode_failure(&error)),
        };
        if frame.flags & i32::try_from(ffi::AV_FRAME_FLAG_CORRUPT).expect("flag fits i32") != 0
            || frame.decode_error_flags != 0
        {
            return Err(BackendError::Corrupt(
                "the decoder concealed damage in the sound".into(),
            ));
        }
        let pts = crate::recovery::pts(frame.pts)
            .ok_or_else(|| BackendError::Failed("decoded sound without a time".into()))?;
        normalize_audio_frame_layout(&mut frame, &self.layout).map_err(failed)?;
        let layout = frame.ch_layout();
        let speakers = SpeakerLayout::new(&layout_speakers(&layout));
        let sample_rate = u32::try_from(frame.sample_rate).unwrap_or(0);
        let planes = frame_planes(&frame, &layout, &mut self.converter).map_err(failed)?;
        Ok(AudioPoll::Chunk(PcmChunk {
            pts,
            sample_rate,
            planes,
            speakers,
        }))
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        match self.decoder.send_packet(None) {
            Ok(()) | Err(RsmpegError::DecoderFlushedError) => Ok(()),
            Err(error) => Err(decode_failure(&error)),
        }
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.decoder.flush_buffers();
        Ok(())
    }
}

fn codec_id(codec: AudioCodec) -> Option<ffi::AVCodecID> {
    Some(match codec {
        AudioCodec::Aac => ffi::AV_CODEC_ID_AAC,
        AudioCodec::Mp2 => ffi::AV_CODEC_ID_MP2,
        AudioCodec::Mp3 => ffi::AV_CODEC_ID_MP3,
        AudioCodec::Opus => ffi::AV_CODEC_ID_OPUS,
        AudioCodec::Vorbis => ffi::AV_CODEC_ID_VORBIS,
        AudioCodec::Flac => ffi::AV_CODEC_ID_FLAC,
        AudioCodec::Alac => ffi::AV_CODEC_ID_ALAC,
        AudioCodec::Ac3 => ffi::AV_CODEC_ID_AC3,
        AudioCodec::Eac3 => ffi::AV_CODEC_ID_EAC3,
        AudioCodec::Dts => ffi::AV_CODEC_ID_DTS,
        AudioCodec::Pcm(_) | AudioCodec::Other(_) => return None,
    })
}

fn stream_layout(audio: &AudioTrack) -> Option<SpeakerLayout> {
    audio
        .speakers
        .or_else(|| SpeakerLayout::default_for(usize::try_from(audio.channels).ok()?))
}

fn extradata(audio: &AudioTrack) -> Vec<u8> {
    const ALAC_ATOM_HEADER: [u8; 12] = *b"\0\0\0\x24alac\0\0\0\0";
    if audio.codec == AudioCodec::Alac {
        return [&ALAC_ATOM_HEADER[..], &audio.codec_private].concat();
    }
    audio.codec_private.to_vec()
}

fn failed(error: impl std::fmt::Display) -> BackendError {
    BackendError::Failed(error.to_string())
}

fn decode_failure(error: &RsmpegError) -> BackendError {
    if error.raw_error() == Some(ffi::AVERROR_INVALIDDATA) {
        BackendError::Corrupt(error.to_string())
    } else {
        failed(error)
    }
}
