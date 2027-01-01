//! A [`Backend`] over the in-house container layer and a platform's decoder sessions, as the
//! mobile hosts read files.

use std::path::Path;
use std::sync::Arc;

use alpha2_host_media::DecodePolicy;
use alpha2_host_media::audio_stream::{AudioBackends, AudioStream};
use alpha2_host_media::stills::StillStream;
use alpha2_host_media::video_stream::{
    DecodePreference, StreamOptions, VideoBackends, VideoStream,
};
use alpha2_media::stills::still_format;
use alpha2_media::{CancelToken, DecodeError, Decoder};
use alpha2_time::MediaTime;

use crate::{Backend, Outcome, VideoDecoder, corpus};

impl VideoDecoder for VideoStream {
    fn presentation_slack(&self) -> MediaTime {
        Self::presentation_slack(self)
    }
}

impl VideoDecoder for StillStream {
    fn presentation_slack(&self) -> MediaTime {
        MediaTime::ZERO
    }
}

/// Decoder sessions behind the container layer.
pub struct ContainerBackend {
    name: &'static str,
    video: Arc<dyn VideoBackends>,
    audio: Arc<dyn AudioBackends>,
    refuses: fn(&str) -> Option<&'static str>,
    resumed_audio_tolerance: f32,
}

impl ContainerBackend {
    /// A backend named `name` whose sessions come from `video` and `audio`, refusing the fixtures
    /// `refuses` names.
    #[must_use]
    pub fn new(
        name: &'static str,
        video: Arc<dyn VideoBackends>,
        audio: Arc<dyn AudioBackends>,
        refuses: fn(&str) -> Option<&'static str>,
    ) -> Self {
        Self {
            name,
            video,
            audio,
            refuses,
            resumed_audio_tolerance: 1e-4,
        }
    }

    /// The backend with [`Backend::resumed_audio_tolerance`] set to `tolerance`, for audio
    /// sessions whose output is quantized.
    #[must_use]
    pub const fn with_resumed_audio_tolerance(mut self, tolerance: f32) -> Self {
        self.resumed_audio_tolerance = tolerance;
        self
    }
}

impl Backend for ContainerBackend {
    fn name(&self) -> &str {
        self.name
    }

    fn open_video(&self, path: &Path) -> Result<Box<dyn VideoDecoder>, DecodeError> {
        let mut head = [0; 12];
        let read = std::fs::File::open(path)
            .and_then(|mut file| std::io::Read::read(&mut file, &mut head))
            .map_err(|error| DecodeError::Adapter(error.to_string()))?;
        if still_format(&head[..read]).is_some() {
            return Ok(Box::new(StillStream::open(path)?));
        }
        Ok(Box::new(VideoStream::open_file(
            path,
            Arc::clone(&self.video),
            StreamOptions::default(),
        )?))
    }

    fn open_audio(
        &self,
        path: &Path,
        sample_rate: u32,
        stream: Option<u32>,
    ) -> Result<Box<dyn Decoder>, DecodeError> {
        Ok(Box::new(AudioStream::open_file(
            path,
            Arc::clone(&self.audio),
            sample_rate,
            stream,
            DecodePolicy::default(),
        )?))
    }

    fn refuses(&self, name: &str) -> Option<&'static str> {
        (self.refuses)(name)
    }

    fn resumed_audio_tolerance(&self) -> f32 {
        self.resumed_audio_tolerance
    }
}

struct OneKind {
    name: &'static str,
    preference: DecodePreference,
    video: Arc<dyn VideoBackends>,
}

impl OneKind {
    fn open(&self, path: &Path) -> Result<VideoStream, DecodeError> {
        VideoStream::open_file(
            path,
            Arc::clone(&self.video),
            StreamOptions {
                preference: self.preference,
                ..StreamOptions::default()
            },
        )
    }
}

impl Backend for OneKind {
    fn name(&self) -> &str {
        self.name
    }

    fn open_video(&self, path: &Path) -> Result<Box<dyn VideoDecoder>, DecodeError> {
        Ok(Box::new(self.open(path)?))
    }

    fn open_audio(
        &self,
        _path: &Path,
        _sample_rate: u32,
        _stream: Option<u32>,
    ) -> Result<Box<dyn Decoder>, DecodeError> {
        Err(DecodeError::Unsupported("video sessions only".into()))
    }

    fn refuses(&self, name: &str) -> Option<&'static str> {
        let first = self
            .open(&corpus(name))
            .and_then(|mut stream| stream.decode_next(&CancelToken::default()).map(|_| stream));
        match first {
            Ok(stream) => {
                let component = stream.decoder_report().component;
                println!("{name}: {} decoder {component:?}", self.name);
                None
            }
            Err(DecodeError::Unsupported(reason)) => {
                println!("{name}: no {} decoder: {reason}", self.name);
                Some("no decoder of this kind takes it")
            }
            Err(_) => None,
        }
    }
}

/// [`crate::video_a_crop_that_begins_midway_starts_with_its_picture`] on the sessions of `video`
/// each of `preferences` gives.
///
/// # Errors
/// What differed.
pub fn a_crop_that_begins_midway_on_each_kind_of_decoder(
    video: &Arc<dyn VideoBackends>,
    preferences: &[DecodePreference],
) -> Outcome {
    let failures = preferences
        .iter()
        .filter_map(|preference| {
            let name = match preference {
                DecodePreference::Auto => "hardware, then software",
                DecodePreference::Hardware => "hardware",
                DecodePreference::Software => "software",
                DecodePreference::SoftwareFirst => "software, then hardware",
            };
            let sessions = OneKind {
                name,
                preference: *preference,
                video: Arc::clone(video),
            };
            crate::video_a_crop_that_begins_midway_starts_with_its_picture(&sessions)
                .err()
                .map(|failures| format!("{name} decoder: {failures}"))
        })
        .collect::<Vec<_>>();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n"))
    }
}
