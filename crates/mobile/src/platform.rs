//! The media backend a session runs on: the platform's codecs and the container layer.

use std::sync::Arc;

use alpha2_media::CancelToken;
use alpha2_model::MediaKind;
use serde_json::{Value, json};

use crate::error::Alpha2Error;
use crate::session::{EngineConfig, ExportOutcome, ExportRequest, LoadedFont, PauseGate, Progress};

/// Everything an export thread needs.
pub(crate) struct ExportJob {
    pub request: ExportRequest,
    #[cfg_attr(
        not(any(target_os = "android", target_vendor = "apple")),
        allow(dead_code)
    )]
    pub config: EngineConfig,
    #[cfg_attr(
        not(any(target_os = "android", target_vendor = "apple")),
        allow(dead_code)
    )]
    pub fonts: Vec<LoadedFont>,
    pub cancel: CancelToken,
    pub paused: Arc<PauseGate>,
    /// Set while the job waits at a frame boundary for the app to return to the foreground.
    pub held: Arc<std::sync::atomic::AtomicBool>,
    #[cfg_attr(
        not(any(target_os = "android", target_vendor = "apple")),
        allow(dead_code)
    )]
    pub budget: alpha2_host_pipeline::export::FrameBudget,
    #[cfg_attr(
        not(any(target_os = "android", target_vendor = "apple")),
        allow(dead_code)
    )]
    pub progress: Arc<Progress>,
}

/// One platform's media backend.
pub(crate) trait Platform: Send + Sync {
    /// The codecs and containers discovered here, as the capabilities' `media` member.
    fn media_capabilities(&self) -> Value;

    fn open_check(&self, path: &std::path::Path, kind: MediaKind)
    -> Result<Option<String>, String>;

    /// Runs `job` to its end on the calling thread.
    fn export(&self, job: ExportJob) -> Result<ExportOutcome, Alpha2Error>;

    /// The video decoders a preview reads sources with, when the platform has any.
    fn video_decoders(&self) -> Option<Arc<dyn alpha2_host_media::video_stream::VideoBackends>> {
        None
    }

    /// The audio decoders a preview reads sources with, when the platform has any.
    fn audio_decoders(&self) -> Option<Arc<dyn alpha2_host_media::audio_stream::AudioBackends>> {
        None
    }

    #[cfg(feature = "plugins")]
    fn video_encoders(&self) -> Option<Arc<dyn alpha2_host_media::encode::VideoEncoders>> {
        None
    }
}

/// The backend of the platform this library runs on.
pub(crate) fn current() -> Arc<dyn Platform> {
    #[cfg(target_os = "android")]
    {
        Arc::new(MediaPlatform {
            name: "android",
            media: crate::export::MediaBackends {
                video_decoders: Arc::new(alpha2_android_media::AndroidVideo::default()),
                audio_decoders: Arc::new(alpha2_host_media::audio_stream::WithPcm(
                    alpha2_android_media::AndroidAudio,
                )),
                video_encoders: Arc::new(alpha2_android_media::AndroidVideoEncoders),
                audio_encoders: Arc::new(alpha2_android_media::AndroidAudioEncoders),
            },
            video_codecs: || alpha2_android_media::AndroidVideoEncoders.available_codecs(),
            audio_codecs: || alpha2_android_media::AndroidAudioEncoders.available_codecs(),
        })
    }
    #[cfg(target_vendor = "apple")]
    {
        Arc::new(MediaPlatform {
            name: if cfg!(target_os = "ios") {
                "ios"
            } else {
                "macos"
            },
            media: crate::export::MediaBackends {
                video_decoders: Arc::new(alpha2_apple_media::AppleVideo::default()),
                audio_decoders: Arc::new(alpha2_host_media::audio_stream::WithPcm(
                    alpha2_apple_media::AppleAudio,
                )),
                video_encoders: Arc::new(alpha2_apple_media::AppleVideoEncoders),
                audio_encoders: Arc::new(alpha2_apple_media::AppleAudioEncoders),
            },
            video_codecs: || alpha2_apple_media::AppleVideoEncoders.available_codecs(),
            audio_codecs: || alpha2_apple_media::AppleAudioEncoders.available_codecs(),
        })
    }
    #[cfg(not(any(target_os = "android", target_vendor = "apple")))]
    Arc::new(NoMedia)
}

/// A platform's codecs behind the container layer.
#[cfg_attr(
    not(any(target_os = "android", target_vendor = "apple")),
    allow(dead_code)
)]
pub(crate) struct MediaPlatform {
    pub name: &'static str,
    pub media: crate::export::MediaBackends,
    /// The video codecs this device's encoders take, probed when asked.
    pub video_codecs: fn() -> Vec<alpha2_media::VideoCodec>,
    /// The audio codecs this device's encoders take, probed when asked.
    pub audio_codecs: fn() -> Vec<alpha2_media::AudioCodec>,
}

impl Platform for MediaPlatform {
    fn media_capabilities(&self) -> Value {
        use alpha2_media::{AudioCodec, VideoCodec};

        // What the device's encoders take; `WebM` needs VP9 or AV1 video and Opus audio.
        let video = (self.video_codecs)();
        let audio = (self.audio_codecs)();
        let mut containers = vec!["mp4", "mov", "mkv", "wav"];
        if video
            .iter()
            .any(|codec| matches!(codec, VideoCodec::Vp9 | VideoCodec::Av1))
            && audio.contains(&AudioCodec::Opus)
        {
            containers.push("webm");
        }
        json!({
            "platform": self.name,
            "containers": containers,
            "videoEncoders": video.iter().map(|codec| codec.as_str()).collect::<Vec<_>>(),
            "audioEncoders": audio.iter().map(|codec| codec.as_str()).collect::<Vec<_>>(),
        })
    }

    fn open_check(
        &self,
        path: &std::path::Path,
        kind: MediaKind,
    ) -> Result<Option<String>, String> {
        crate::export::probe_source(path, kind, &self.media)
    }

    fn export(&self, job: ExportJob) -> Result<ExportOutcome, Alpha2Error> {
        crate::export::export(&job, &self.media)
    }

    fn video_decoders(&self) -> Option<Arc<dyn alpha2_host_media::video_stream::VideoBackends>> {
        Some(Arc::clone(&self.media.video_decoders))
    }

    fn audio_decoders(&self) -> Option<Arc<dyn alpha2_host_media::audio_stream::AudioBackends>> {
        Some(Arc::clone(&self.media.audio_decoders))
    }

    #[cfg(feature = "plugins")]
    fn video_encoders(&self) -> Option<Arc<dyn alpha2_host_media::encode::VideoEncoders>> {
        Some(Arc::clone(&self.media.video_encoders))
    }
}

/// A build without a media backend: renders nothing that reads or writes media.
#[cfg(not(any(target_os = "android", target_vendor = "apple")))]
struct NoMedia;

#[cfg(not(any(target_os = "android", target_vendor = "apple")))]
impl Platform for NoMedia {
    fn media_capabilities(&self) -> Value {
        json!({ "containers": [], "videoDecoders": [], "videoEncoders": [], "audioEncoders": [] })
    }

    fn open_check(
        &self,
        path: &std::path::Path,
        _kind: MediaKind,
    ) -> Result<Option<String>, String> {
        match crate::export::open_still(path).map_err(|error| error.to_string())? {
            Some(_) => Ok(None),
            None => Err(unsupported().to_string()),
        }
    }

    fn export(&self, job: ExportJob) -> Result<ExportOutcome, Alpha2Error> {
        job.paused.wait_while_paused(&job.cancel, &job.held);
        if job.cancel.is_cancelled() {
            return Err(Alpha2Error::Aborted);
        }
        let _ = job.request;
        Err(unsupported())
    }
}

#[cfg(not(any(target_os = "android", target_vendor = "apple")))]
fn unsupported() -> Alpha2Error {
    Alpha2Error::Unsupported {
        reason: format!(
            "this build has no media backend for {}",
            std::env::consts::OS
        ),
    }
}
