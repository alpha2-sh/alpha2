//! The video encoder a native sink drives: an `FFmpeg` encoder or `OpenH264`.
//!
//! `OpenH264` answers in `FFmpeg`'s terms (`EncoderDrainError` when it has no packet ready).

use std::collections::VecDeque;
use std::fmt;

use alpha2_ffmpeg_bridge::EncoderContext;
use alpha2_media::{ColorMetadata, EncodeError};
use rsmpeg::avcodec::{AVCodecParameters, AVPacket};
use rsmpeg::avutil::{AVFrame, AVRational, av_rescale_q};
use rsmpeg::error::RsmpegError;
use rsmpeg::ffi;

use crate::bitstream::EncodedVideoFilter;
use crate::openh264::OpenH264Encoder;
use crate::video_encode::KeyFrames;

pub(crate) enum VideoEncoderBackend {
    /// Closed under the `MediaFoundation` lock when it is an `_mf` encoder.
    Ffmpeg(EncoderContext),
    OpenH264(Box<OpenH264Encoder>),
}

#[derive(Debug)]
pub(crate) enum VideoSendError {
    Ffmpeg(RsmpegError),
    OpenH264(String),
}

impl fmt::Display for VideoSendError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ffmpeg(error) => error.fmt(formatter),
            Self::OpenH264(message) => formatter.write_str(message),
        }
    }
}

impl VideoEncoderBackend {
    pub(crate) fn time_base(&self) -> AVRational {
        match self {
            Self::Ffmpeg(encoder) => encoder.time_base,
            Self::OpenH264(encoder) => encoder.time_base(),
        }
    }

    pub(crate) fn codec_id(&self) -> ffi::AVCodecID {
        match self {
            Self::Ffmpeg(encoder) => encoder.codec_id,
            Self::OpenH264(_) => ffi::AV_CODEC_ID_H264,
        }
    }

    pub(crate) fn codec_parameters(&self) -> AVCodecParameters {
        match self {
            Self::Ffmpeg(encoder) => encoder.extract_codecpar(),
            Self::OpenH264(encoder) => encoder.codec_parameters(),
        }
    }

    /// Hands one frame over, or with `None` ends the stream.
    pub(crate) fn send_frame(&mut self, frame: Option<&AVFrame>) -> Result<(), VideoSendError> {
        match self {
            Self::Ffmpeg(encoder) => encoder.send_frame(frame).map_err(VideoSendError::Ffmpeg),
            Self::OpenH264(encoder) => encoder.send(frame).map_err(VideoSendError::OpenH264),
        }
    }

    pub(crate) fn receive_packet(&mut self) -> Result<AVPacket, RsmpegError> {
        match self {
            Self::Ffmpeg(encoder) => encoder.receive_packet(),
            Self::OpenH264(encoder) => encoder.receive(),
        }
    }
}

pub(crate) fn stamp(frame: &mut AVFrame, pts: i64, is_key: bool) {
    frame.set_pts(pts);
    frame.set_pict_type(if is_key {
        ffi::AV_PICTURE_TYPE_I
    } else {
        ffi::AV_PICTURE_TYPE_NONE
    });
}

pub(crate) struct TaggedVideoEncoder {
    backend: VideoEncoderBackend,
    key_frame_pts: Vec<i64>,
    color: (
        ffi::AVColorPrimaries,
        ffi::AVColorTransferCharacteristic,
        ffi::AVColorSpace,
        ffi::AVColorRange,
    ),
    filter: Option<EncodedVideoFilter>,
    filtered: VecDeque<AVPacket>,
    filter_flushed: bool,
    videotoolbox_sei_of: Option<alpha2_media::VideoCodec>,
}

#[derive(Debug)]
pub(crate) enum VideoReceiveError {
    Codec(RsmpegError),
    Filter(EncodeError),
}

impl TaggedVideoEncoder {
    pub(crate) fn new(
        backend: VideoEncoderBackend,
        color: ColorMetadata,
        key_frames: Option<&KeyFrames>,
    ) -> Result<Self, EncodeError> {
        let filter =
            EncodedVideoFilter::tagging(&backend.codec_parameters(), color, backend.time_base())?;
        let videotoolbox_sei_of = match &backend {
            VideoEncoderBackend::Ffmpeg(encoder) => match encoder.codec().name().to_bytes() {
                b"h264_videotoolbox" => Some(alpha2_media::VideoCodec::H264),
                b"hevc_videotoolbox" => Some(alpha2_media::VideoCodec::Hevc),
                _ => None,
            },
            VideoEncoderBackend::OpenH264(_) => None,
        };
        let time_base = backend.time_base();
        let key_frame_pts = key_frames.map_or_else(Vec::new, |keys| {
            keys.times
                .iter()
                .map(|time| av_rescale_q(time.ticks(), crate::convert::tick_base(), time_base))
                .collect()
        });
        Ok(Self {
            backend,
            key_frame_pts,
            color: crate::convert::color_tags(color),
            filter,
            filtered: VecDeque::new(),
            filter_flushed: false,
            videotoolbox_sei_of,
        })
    }

    pub(crate) fn time_base(&self) -> AVRational {
        self.backend.time_base()
    }

    pub(crate) fn codec_id(&self) -> ffi::AVCodecID {
        self.backend.codec_id()
    }

    pub(crate) fn codec_parameters(&self) -> AVCodecParameters {
        self.filter.as_ref().map_or_else(
            || self.backend.codec_parameters(),
            EncodedVideoFilter::parameters,
        )
    }

    pub(crate) fn send_frame(&mut self, frame: Option<&AVFrame>) -> Result<(), VideoSendError> {
        let Some(frame) = frame else {
            return self.backend.send_frame(None);
        };
        let mut tagged = frame.clone();
        alpha2_ffmpeg_bridge::set_frame_color(&mut tagged, self.color);
        let is_key = self.key_frame_pts.binary_search(&frame.pts).is_ok();
        stamp(&mut tagged, frame.pts, is_key);
        self.backend.send_frame(Some(&tagged))
    }

    pub(crate) fn receive_packet(&mut self) -> Result<AVPacket, VideoReceiveError> {
        loop {
            if let Some(packet) = self.filtered.pop_front() {
                return Ok(packet);
            }
            let received = self
                .backend
                .receive_packet()
                .map_err(VideoReceiveError::Codec)
                .and_then(|mut packet| {
                    if let Some(codec) = self.videotoolbox_sei_of {
                        crate::vt_sei::strip_vt_user_data_sei(&mut packet, codec)
                            .map_err(VideoReceiveError::Filter)?;
                    }
                    Ok(packet)
                });
            let Some(filter) = self.filter.as_mut() else {
                return received;
            };
            match received {
                Ok(packet) => self
                    .filtered
                    .extend(filter.filter(packet).map_err(VideoReceiveError::Filter)?),
                Err(VideoReceiveError::Codec(RsmpegError::EncoderFlushedError))
                    if !self.filter_flushed =>
                {
                    self.filter_flushed = true;
                    self.filtered
                        .extend(filter.flush().map_err(VideoReceiveError::Filter)?);
                }
                Err(error) => return Err(error),
            }
        }
    }
}
