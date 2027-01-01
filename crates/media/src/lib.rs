//! Host-independent media vocabulary and I/O contracts.
//!
//! Source identity and color, decoded frames and audio blocks, the decoder and encoder traits
//! that platform bindings implement, and output rate control. Shared by the renderer, the model
//! and the platform bindings.

mod color;
mod container;
mod exif;
mod failure;
mod ids;
mod io;
mod panic_text;
mod pcm;
mod pixels;
mod rate_control;
mod rate_control_json;
#[cfg(feature = "stills")]
pub mod stills;
mod url;

pub use color::{
    ColorMatrix, ColorMetadata, ColorPrimaries, ColorRange, DynamicRange, TransferFunction,
    YcbcrLevels, YuvEncoding,
};
pub use container::{
    Container, ContainerError, ExportAudioCodec, ExportFormat, ExportFormatRequest,
    resolve_export_format,
};
pub use exif::exif_orientation;
pub use failure::FailureClass;
pub use ids::{IdError, MAX_ID_BYTES, SourceId};
pub use io::{
    AudioBlock, AudioBlockProvider, AudioBlockSink, AudioSpan, CancelToken, ChromaLocation,
    ContainerCrop, DecodeError, DecodeEvent, DecodeRequest, DecodeRequestKind, DecodeResult,
    DecodedVideoFrame, Decoder, EmojiPolicy, EncodeError, EncodeEvent, EncodeSink, EncoderRefusal,
    GPU_TIMEOUT_MESSAGE, GpuFault, HostTexture, HostTexturePixels, MAX_AUDIO_CHANNELS,
    MAX_FRAME_DIMENSION, MAX_FRAME_PIXELS, OpenFailureKind, Orientation, PixelFormat, Plane,
    Premultiplication, RasterColorSpace, Rect, Rotation, SampleAspectRatio, SourceAlpha,
    SourceFailure, SourceUrl, Speaker, SpeakerLayout, StreamAlpha, StreamInfo, StreamKind,
    TextAlign, TextTexture, YuvFormat, frame_size_supported, sample_ticks_floor,
};
pub use panic_text::panic_text;
pub use pcm::{PcmSampleFormat, pcm_integer};
pub use pixels::{
    BitDepth, Chroma, OutputPixels, OutputPixelsError, PixelLayout, PlaneLayout, resolve_pixels,
};
pub use rate_control::{
    AudioCodec, BitrateMode, FRAME_RATE_EXPONENT, MIN_VIDEO_BITRATE, QualityLevel, REFERENCE_FPS,
    REFERENCE_PIXELS, RESOLUTION_EXPONENT, RateControlError, VideoCodec, VideoRateControl,
    codec_factor, level_quantizer, resolve_audio_bitrate, resolve_video_rate_control,
};
pub use rate_control_json::{
    quality_levels_json, resolve_audio_bitrate_for, resolve_rate_control_json,
};
pub use url::shown_url;
