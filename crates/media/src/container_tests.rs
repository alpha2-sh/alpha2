use serde_json::Value;

use crate::{
    AudioCodec, Container, ContainerError, ExportAudioCodec, ExportFormat, ExportFormatRequest,
    VideoCodec, resolve_export_format,
};

fn corpus() -> Value {
    serde_json::from_str(include_str!(
        "../../../tests/cases/export-container-corpus.json"
    ))
    .expect("container corpus is JSON")
}

fn strings(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .expect("array")
        .iter()
        .map(|item| item.as_str().expect("string"))
        .collect()
}

fn optional<T: std::str::FromStr>(value: &Value) -> Option<T>
where
    T::Err: std::fmt::Debug,
{
    value.as_str().map(|text| text.parse().expect("known name"))
}

#[test]
fn the_policy_matches_the_shared_corpus() {
    let corpus = corpus();
    let containers = corpus["containers"].as_array().expect("containers");
    assert_eq!(containers.len(), Container::ALL.len());
    for (case, container) in containers.iter().zip(Container::ALL) {
        assert_eq!(case["id"], container.as_str());
        assert_eq!(case["id"].as_str().unwrap().parse(), Ok(container));
        assert_eq!(strings(&case["extensions"]), container.extensions());
        assert_eq!(
            strings(&case["audioOnlyExtensions"]),
            container.audio_only_extensions()
        );
        assert_eq!(case["mime"], container.mime_type());
        assert_eq!(case["audioMime"], container.audio_mime_type());
        let video: Vec<&str> = container
            .video_codecs()
            .iter()
            .map(|c| c.as_str())
            .collect();
        assert_eq!(strings(&case["video"]), video, "{container}");
        let audio: Vec<&str> = container
            .audio_codecs()
            .iter()
            .map(|c| c.as_str())
            .collect();
        assert_eq!(strings(&case["audio"]), audio, "{container}");
        assert_eq!(
            case["defaultVideoCodec"].as_str(),
            container.default_video_codec().map(VideoCodec::as_str)
        );
        assert_eq!(
            case["defaultAudioCodec"],
            container.default_audio_codec().as_str()
        );
    }
}

fn error_kind(error: &ContainerError) -> &'static str {
    match error {
        ContainerError::Unknown(_) => "unknown",
        ContainerError::UnknownAudioCodec(_) => "unknown-audio-codec",
        ContainerError::UnknownExtension { .. } => "unknown-extension",
        ContainerError::ExtensionMismatch { .. } => "extension-mismatch",
        ContainerError::AudioOnlyExtension { .. } => "audio-only-extension",
        ContainerError::NoStreams => "no-streams",
        ContainerError::VideoNotOffered { .. } => "video-not-offered",
        ContainerError::VideoCodecWithoutVideo { .. } => "video-codec-without-video",
        ContainerError::VideoCodecNotOffered { .. } => "video-codec-not-offered",
        ContainerError::AudioCodecNotOffered { .. } => "audio-codec-not-offered",
    }
}

#[test]
fn every_resolve_case_matches_the_shared_corpus() {
    let mut refused = std::collections::BTreeSet::new();
    for case in corpus()["resolve"].as_array().expect("resolve") {
        let resolved = resolve_export_format(&ExportFormatRequest {
            container: optional(&case["container"]),
            output_extension: case["extension"].as_str(),
            video: optional(&case["video"]),
            audio: optional(&case["audio"]),
            include_video: case.get("includeVideo").is_none_or(|value| value == true),
            include_audio: case.get("includeAudio").is_none_or(|value| value == true),
        });
        if let Some(ok) = case.get("ok") {
            let ExportFormat {
                container,
                video,
                audio,
            } = resolved.unwrap_or_else(|error| panic!("{case}: {error}"));
            assert_eq!(
                *ok,
                serde_json::json!([
                    container.as_str(),
                    video.map(VideoCodec::as_str),
                    audio.as_str()
                ]),
                "{case}"
            );
        } else {
            let error = resolved.expect_err(&case.to_string());
            assert_eq!(case["error"], error_kind(&error), "{case}: {error}");
            refused.insert(error_kind(&error));
        }
    }
    assert_eq!(
        refused.into_iter().collect::<Vec<_>>(),
        [
            "audio-codec-not-offered",
            "audio-only-extension",
            "extension-mismatch",
            "no-streams",
            "unknown-extension",
            "video-codec-not-offered",
            "video-codec-without-video",
            "video-not-offered",
        ],
        "the corpus holds a case of every refusal a resolve can give"
    );
}

#[test]
fn offered_codecs_are_engine_codecs_with_the_default_first() {
    for container in Container::ALL {
        assert_eq!(
            container.video_codecs().is_empty(),
            container == Container::Wav
        );
        assert_ne!(container.audio_codecs(), []);
        for codec in container.video_codecs() {
            assert!(VideoCodec::ALL.contains(codec));
            assert!(container.offers_video(*codec));
        }
        for codec in container.audio_codecs() {
            assert!(ExportAudioCodec::ALL.contains(codec));
            assert_eq!(codec.pcm().is_some(), container == Container::Wav);
            assert_ne!(codec.pcm().is_some(), codec.encoded().is_some());
            assert!(container.offers_audio(*codec));
        }
        assert_eq!(
            container.default_video_codec(),
            container.video_codecs().first().copied()
        );
        assert_eq!(container.default_audio_codec(), container.audio_codecs()[0]);
        let spelled: Container =
            serde_json::from_value(serde_json::json!(container.as_str())).expect("serde");
        assert_eq!(spelled, container);
    }
}

#[test]
fn extensions_name_containers_case_insensitively() {
    assert_eq!(Container::from_extension("MOV"), Some(Container::Mov));
    assert_eq!(Container::from_extension("Webm"), Some(Container::Webm));
    assert_eq!(Container::from_extension("M4V"), Some(Container::Mp4));
    assert_eq!(Container::from_extension(""), None);
    assert_eq!(Container::from_extension("mp4.partial"), None);
    assert_eq!(Container::from_extension("matroska"), None);
    assert_eq!(
        "matroska".parse::<Container>(),
        Err(ContainerError::Unknown("matroska".to_owned()))
    );
}

fn refusal(request: ExportFormatRequest<'_>) -> String {
    resolve_export_format(&request)
        .expect_err("refused")
        .to_string()
}

#[test]
fn errors_name_what_the_container_offers() {
    assert_eq!(
        refusal(ExportFormatRequest {
            container: Some(Container::Webm),
            output_extension: Some("webm"),
            video: Some(VideoCodec::H264),
            ..ExportFormatRequest::default()
        }),
        "webm does not offer video codec h264; it offers vp9, av1"
    );
    assert_eq!(
        refusal(ExportFormatRequest {
            container: Some(Container::Mov),
            output_extension: Some("mp4"),
            ..ExportFormatRequest::default()
        }),
        "a mov output must end in .mov, not \".mp4\""
    );
    assert_eq!(
        refusal(ExportFormatRequest {
            output_extension: Some("avi"),
            ..ExportFormatRequest::default()
        }),
        "the output extension \".avi\" names no container; use one of .mp4, .m4v, .mov, .mkv, .webm"
    );
}

#[test]
fn m4a_is_accepted_only_without_video() {
    let audio_only = ExportFormatRequest {
        output_extension: Some("m4a"),
        include_video: false,
        ..ExportFormatRequest::default()
    };
    assert_eq!(
        resolve_export_format(&audio_only),
        Ok(ExportFormat {
            container: Container::Mp4,
            video: None,
            audio: ExportAudioCodec::Aac,
        })
    );
    assert_eq!(
        refusal(ExportFormatRequest {
            include_video: true,
            ..audio_only
        }),
        "\".m4a\" names a mp4 output without video; a mp4 output with video ends in .mp4, .m4v"
    );
    assert_eq!(
        refusal(ExportFormatRequest {
            container: Some(Container::Mp4),
            output_extension: Some("mka"),
            ..audio_only
        }),
        "a mp4 output must end in .mp4, .m4v, .m4a, not \".mka\""
    );
    assert_eq!(Container::from_extension("m4a"), None);
    assert_eq!(
        Container::from_audio_only_extension("M4A"),
        Some(Container::Mp4)
    );
    assert_eq!(Container::from_audio_only_extension("mp4"), None);
}

#[test]
fn an_output_without_video_is_refused_what_only_video_takes() {
    let audio_only = ExportFormatRequest {
        include_video: false,
        ..ExportFormatRequest::default()
    };
    assert_eq!(
        refusal(ExportFormatRequest {
            output_extension: Some("wav"),
            ..ExportFormatRequest::default()
        }),
        "wav holds sound only; it takes an output without video"
    );
    assert_eq!(
        refusal(ExportFormatRequest {
            output_extension: Some("mkv"),
            video: Some(VideoCodec::Hevc),
            ..audio_only
        }),
        "video codec hevc was named for an output without video"
    );
    assert_eq!(
        refusal(ExportFormatRequest {
            include_audio: false,
            ..audio_only
        }),
        "an output without video and without audio holds nothing"
    );
    assert_eq!(
        refusal(ExportFormatRequest {
            output_extension: Some("ogg"),
            ..audio_only
        }),
        "the output extension \".ogg\" names no container; use one of .mp4, .m4v, .m4a, .mov, \
         .mkv, .webm, .wav"
    );
    assert_eq!(
        refusal(ExportFormatRequest {
            output_extension: Some("wav"),
            audio: Some(ExportAudioCodec::Opus),
            ..audio_only
        }),
        "wav does not offer audio codec opus; it offers pcm-f32, pcm-s24, pcm-s16"
    );
}

#[test]
fn an_export_audio_codec_is_an_encoded_codec_or_pcm() {
    for codec in ExportAudioCodec::ALL {
        assert_eq!(codec.as_str().parse(), Ok(codec));
        let spelled: ExportAudioCodec =
            serde_json::from_value(serde_json::json!(codec.as_str())).expect("serde");
        assert_eq!(spelled, codec);
        if let Some(encoded) = codec.encoded() {
            assert_eq!(encoded.as_str(), codec.as_str());
            assert_eq!(ExportAudioCodec::from(encoded), codec);
        }
    }
    assert_eq!(ExportAudioCodec::from(AudioCodec::Opus).pcm(), None);
    assert_eq!(
        "mp3".parse::<ExportAudioCodec>().unwrap_err().to_string(),
        "unknown audio codec \"mp3\"; expected one of aac, opus, pcm-f32, pcm-s24, pcm-s16"
    );
}
