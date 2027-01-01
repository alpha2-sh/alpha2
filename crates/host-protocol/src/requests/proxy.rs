//! The `proxy` request and its result.

use std::path::PathBuf;

use alpha2_model::MAX_CANVAS_DIMENSION;
use alpha2_time::FrameRate;
use serde::{Deserialize, Serialize};

use super::RequestError;

/// The longer edge of a proxy whose request names none, in pixels.
pub const DEFAULT_PROXY_LONG_EDGE: u32 = 960;

/// Names how the host makes a proxy. Another value means that it makes other files now than the
/// ones that carry this one.
pub const PROXY_RECIPE: &str = "alpha2-host/1";

/// The longest time between two key frames a proxy may have, in seconds.
pub const MAX_PROXY_KEYFRAME_INTERVAL_SECONDS: f64 = 60.0;

/// A `proxy` request: makes a lighter MP4 copy of one file's video and sound.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GenerateProxyRequest {
    /// Always the protocol version.
    pub protocol_version: u32,
    /// The caller's id for the request.
    pub request_id: String,
    /// Always `proxy`.
    pub operation: String,
    /// The frame's attachment list, read with the frame.
    #[serde(default, rename = "attachments")]
    _attachments: serde::de::IgnoredAny,
    /// The original.
    pub input: super::MediaLocation,
    /// The MP4 file written.
    pub output_path: PathBuf,
    /// Replace a regular file at `output_path` once the proxy is whole; otherwise an existing one
    /// is refused.
    #[serde(default)]
    pub overwrite: bool,
    /// The proxy's longer displayed edge in pixels; an original is never enlarged.
    #[serde(default = "default_long_edge")]
    pub long_edge: u32,
    /// The longest time between two key frames, in seconds.
    #[serde(default = "default_keyframe_interval")]
    pub keyframe_interval_seconds: f64,
    /// The video codec.
    #[serde(default)]
    pub video_codec: ProxyVideoCodec,
    /// What happens to the original's sound.
    #[serde(default)]
    pub audio: ProxyAudio,
    /// What happens to an HDR original.
    #[serde(default)]
    pub hdr: ProxyHdr,
    /// What happens to an original with transparency.
    #[serde(default)]
    pub alpha: ProxyAlpha,
}

/// The video codec of a proxy.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ProxyVideoCodec {
    /// H.264.
    #[default]
    H264,
}

/// The sound of a proxy.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ProxyAudio {
    /// The original's packets where an MP4 file holds them as they are, else as [`Self::Aac`].
    #[default]
    CopyOrAac,
    /// Encoded again at the original's sample rate.
    Aac,
    /// None.
    Discard,
}

/// How a proxy treats an HDR original.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ProxyHdr {
    /// It is refused.
    #[default]
    Reject,
}

/// How a proxy treats an original with transparency.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ProxyAlpha {
    /// It is refused.
    #[default]
    Reject,
}

impl GenerateProxyRequest {
    /// # Errors
    /// `INVALID_REQUEST` for another operation or a URL in `outputPath`; `INVALID_INPUT` for an
    /// `outputPath` that is empty or does not end in `.mp4`, and a `longEdge` or
    /// `keyframeIntervalSeconds` out of range.
    pub fn check(&self) -> Result<(), RequestError> {
        if self.operation != "proxy" {
            return Err(RequestError::invalid_request(
                "invalid request: the operation is not `proxy`",
            ));
        }
        super::refuse_url("outputPath", &self.output_path)?;
        if !self
            .output_path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("mp4"))
        {
            return Err(RequestError::invalid_input(
                "outputPath: a proxy is an MP4 file, so its name ends in .mp4",
            ));
        }
        if !(2..=MAX_CANVAS_DIMENSION).contains(&self.long_edge) {
            return Err(RequestError::invalid_input(format!(
                "longEdge: {} is not from 2 to {MAX_CANVAS_DIMENSION}",
                self.long_edge
            )));
        }
        let interval = self.keyframe_interval_seconds;
        if !(interval > 0.0 && interval <= MAX_PROXY_KEYFRAME_INTERVAL_SECONDS) {
            return Err(RequestError::invalid_input(format!(
                "keyframeIntervalSeconds: {interval} is not above 0 and at most \
                 {MAX_PROXY_KEYFRAME_INTERVAL_SECONDS}"
            )));
        }
        Ok(())
    }
}

const fn default_long_edge() -> u32 {
    DEFAULT_PROXY_LONG_EDGE
}

const fn default_keyframe_interval() -> f64 {
    1.0
}

/// The size of a proxy whose original is displayed at `shown`: its longer edge at most
/// `long_edge`, never enlarged, each edge rounded to an even number.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "at most the u32 edge it was scaled down from, plus one"
)]
pub fn proxy_size(shown: (u32, u32), long_edge: u32) -> (u32, u32) {
    let longer = shown.0.max(shown.1).max(1);
    let scale = (f64::from(long_edge) / f64::from(longer)).min(1.0);
    let even = |edge: u32| ((f64::from(edge) * scale / 2.0).round() as u32 * 2).max(2);
    (even(shown.0), even(shown.1))
}

/// One audio stream of a proxy.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyAudioTrack {
    /// `aac`, or `pcm-s16` at a sample rate AAC does not have.
    pub codec: &'static str,
    /// The original's sample rate.
    pub sample_rate: u32,
    /// The original's channel count.
    pub channels: u32,
    /// Whether it is the original's packets.
    pub copied: bool,
}

/// The result of a `proxy` request.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateProxyResult {
    /// The absolute path of the file written.
    pub output: String,
    /// [`PROXY_RECIPE`], to keep with the file.
    pub recipe: &'static str,
    /// Width in square pixels.
    pub width: u32,
    /// Height in square pixels.
    pub height: u32,
    /// The proxy's measured frame rate.
    pub frame_rate: Option<FrameRate>,
    /// The proxy's measured duration, in ticks.
    pub duration_ticks: Option<i64>,
    /// The proxy's audio streams, in the order of the original's.
    pub audio_streams: Vec<ProxyAudioTrack>,
    /// The video encoder's `FFmpeg` name.
    pub video_encoder: String,
    /// `gpu-resident` when pictures reached the encoder without a readback, else `readback`.
    pub video_pipeline: String,
    /// Whether every picture was decoded in hardware.
    pub hardware_decode: bool,
    /// Why pictures were decoded in software, `None` when none was or none was tried in hardware.
    pub hardware_fallback_reason: Option<String>,
    /// The file's size in bytes.
    pub bytes: u64,
    /// How long the request ran, in milliseconds.
    pub elapsed_ms: f64,
}
