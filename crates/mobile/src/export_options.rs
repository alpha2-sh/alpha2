//! The output settings of an export request, with the desktop host's meaning and refusals.

use alpha2_host_core::rate_control::MAX_QUANTIZER;
use alpha2_media::{
    AudioCodec, BitDepth, BitrateMode, Container, OutputPixels, OutputPixelsError, PixelLayout,
    QualityLevel, VideoCodec, VideoRateControl,
};
use alpha2_time::FrameRate;
use serde_json::{Value, json};

use crate::error::Alpha2Error;

/// A frame rate of `num / den` frames per second.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct FrameRateValue {
    /// Frames.
    pub num: u32,
    /// Per this many seconds.
    pub den: u32,
}

/// An export's video rate: one of the engine's quality levels, or an explicit rate.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum VideoQuality {
    /// `very-low`, `low`, `medium`, `high` or `very-high`, resolved for the codec, picture size
    /// and frame rate as on every surface.
    Level {
        /// The level's name.
        level: String,
    },
    /// Bits per second, held `variable` (the default) or `constant`. With a `quantizer` on the
    /// codec's own scale (0 to 255) the bitrate is the fallback for an encoder without one.
    Explicit {
        /// Bits per second, above zero.
        bitrate: u64,
        /// `variable` or `constant`.
        mode: Option<String>,
        /// A constant quantizer.
        quantizer: Option<u32>,
    },
}

/// An export's audio rate: one of the engine's quality levels, or bits per second.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum AudioQuality {
    /// `very-low`, `low`, `medium`, `high` or `very-high`, resolved for the codec.
    Level {
        /// The level's name.
        level: String,
    },
    /// Bits per second, above zero.
    Explicit {
        /// Bits per second.
        bitrate: u32,
    },
}

/// A loudness to normalize an export's mix to (EBU R128, ITU-R BS.1770-4).
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct LoudnessTarget {
    /// Integrated loudness, in `-60..=0` LUFS.
    pub target_lufs: f64,
    /// The true-peak ceiling in `-20..=0` dBTP; -1 when unset. When the target would pass it,
    /// the gain is lowered and the export left quieter than the target.
    #[uniffi(default = None)]
    pub true_peak_ceiling_dbtp: Option<f64>,
}

/// The loudness target of a request, refused as the desktop refuses it: out of range, without
/// the export's audio, or for a project that hears nothing.
pub(crate) fn loudness(
    requested: Option<LoudnessTarget>,
    include_audio: bool,
    audible: bool,
) -> Result<Option<alpha2_host_core::LoudnessTarget>, Alpha2Error> {
    let Some(requested) = requested else {
        return Ok(None);
    };
    let target = alpha2_host_core::LoudnessTarget::new(
        requested.target_lufs,
        requested
            .true_peak_ceiling_dbtp
            .unwrap_or(alpha2_host_core::DEFAULT_TRUE_PEAK_CEILING_DBTP),
    )
    .map_err(Alpha2Error::invalid)?;
    if !include_audio {
        return Err(Alpha2Error::invalid(
            "loudness normalizes the export's audio and needs includeAudio: true",
        ));
    }
    if !audible {
        return Err(Alpha2Error::invalid(
            "loudness normalization needs the export's audio, and no source the project uses is audible",
        ));
    }
    Ok(Some(target))
}

/// The output frame rate: `requested`, or the project's when absent.
pub(crate) fn frame_rate(
    requested: Option<FrameRateValue>,
    project: FrameRate,
) -> Result<FrameRate, Alpha2Error> {
    requested.map_or(Ok(project), |rate| {
        FrameRate::new(rate.num, rate.den)
            .map_err(|error| Alpha2Error::invalid(format!("frameRate: {error}")))
    })
}

fn level(field: &str, name: &str) -> Result<QualityLevel, Alpha2Error> {
    name.parse()
        .map_err(|error| Alpha2Error::invalid(format!("{field}: {error}")))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedVideoRate {
    pub control: VideoRateControl,
    pub level: Option<QualityLevel>,
}

impl ResolvedVideoRate {
    pub(crate) fn to_json(self, applied: &str) -> Value {
        json!({
            "bitrate": self.control.bitrate,
            "mode": self.control.mode.as_str(),
            "quantizer": self.control.quantizer,
            "level": self.level.map(QualityLevel::as_str),
            "applied": applied,
        })
    }
}

/// The rate control `quality` asks of `codec` at `width` by `height` and `rate`; the default
/// level when absent.
pub(crate) fn video_rate(
    quality: Option<&VideoQuality>,
    codec: VideoCodec,
    (width, height): (u32, u32),
    rate: FrameRate,
) -> Result<ResolvedVideoRate, Alpha2Error> {
    const FIELD: &str = "videoQuality";
    let level = match quality {
        None => QualityLevel::default(),
        Some(VideoQuality::Level { level: name }) => level(FIELD, name)?,
        Some(VideoQuality::Explicit {
            bitrate,
            mode,
            quantizer,
        }) => {
            if *bitrate == 0 {
                return Err(Alpha2Error::invalid(format!(
                    "{FIELD}.bitrate must be a positive integer number of bits per second, received {bitrate}"
                )));
            }
            let mode = mode
                .as_deref()
                .map_or(Ok(BitrateMode::default()), str::parse)
                .map_err(|error| Alpha2Error::invalid(format!("{FIELD}.mode: {error}")))?;
            if let Some(quantizer) = quantizer.filter(|quantizer| *quantizer > MAX_QUANTIZER) {
                return Err(Alpha2Error::invalid(format!(
                    "{FIELD}.quantizer must be an integer from 0 to {MAX_QUANTIZER}, received {quantizer}"
                )));
            }
            let control = VideoRateControl::bitrate(*bitrate, mode)
                .map_err(|error| Alpha2Error::invalid(format!("{FIELD}.bitrate: {error}")))?;
            return Ok(ResolvedVideoRate {
                control: VideoRateControl {
                    quantizer: *quantizer,
                    ..control
                },
                level: None,
            });
        }
    };
    let control = alpha2_media::resolve_video_rate_control(codec, width, height, rate, level)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    Ok(ResolvedVideoRate {
        control,
        level: Some(level),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedAudioRate {
    pub bitrate: u32,
    pub level: Option<QualityLevel>,
}

impl ResolvedAudioRate {
    pub(crate) fn to_json(self) -> Value {
        json!({
            "bitrate": self.bitrate,
            "level": self.level.map(QualityLevel::as_str),
        })
    }
}

pub(crate) fn check_audio_quality(quality: Option<&AudioQuality>) -> Result<(), Alpha2Error> {
    match quality {
        Some(AudioQuality::Level { level: name }) => level("audioQuality", name).map(|_| ()),
        Some(AudioQuality::Explicit { bitrate: 0 }) => Err(Alpha2Error::invalid(
            "audioQuality.bitrate must be a positive integer number of bits per second, received 0",
        )),
        Some(AudioQuality::Explicit { .. }) | None => Ok(()),
    }
}

/// The bitrate `quality` asks of `codec`; the default level when absent.
pub(crate) fn audio_rate(
    quality: Option<&AudioQuality>,
    codec: AudioCodec,
) -> Result<ResolvedAudioRate, Alpha2Error> {
    check_audio_quality(quality)?;
    Ok(match quality {
        Some(AudioQuality::Explicit { bitrate }) => ResolvedAudioRate {
            bitrate: *bitrate,
            level: None,
        },
        Some(AudioQuality::Level { level: name }) => {
            let level = level("audioQuality", name)?;
            ResolvedAudioRate {
                bitrate: alpha2_media::resolve_audio_bitrate(codec, level),
                level: Some(level),
            }
        }
        None => ResolvedAudioRate {
            bitrate: alpha2_media::resolve_audio_bitrate(codec, QualityLevel::default()),
            level: Some(QualityLevel::default()),
        },
    })
}

/// 10-bit 4:2:0 is P010, which `VideoToolbox` and `MediaCodec` both take.
pub(crate) fn pixels(
    codec: VideoCodec,
    container: Container,
    bit_depth: Option<u8>,
) -> Result<PixelLayout, Alpha2Error> {
    let bit_depth = bit_depth
        .map(|bits| {
            BitDepth::from_bits(bits)
                .ok_or_else(|| Alpha2Error::invalid(format!("bitDepth: {bits} is not 8 or 10")))
        })
        .transpose()?;
    alpha2_media::resolve_pixels(
        codec,
        container,
        OutputPixels {
            bit_depth,
            alpha: false,
        },
    )
    .map(PixelLayout::as_p010)
    .map_err(|error| {
        let field = match error {
            OutputPixelsError::BitDepthUnsupported { .. } => "bitDepth",
            _ => "videoCodec",
        };
        Alpha2Error::invalid(format!("{field}: {error}"))
    })
}

pub(crate) fn check_intermediate(
    pixels: PixelLayout,
    intermediate: wgpu::TextureFormat,
) -> Result<(), Alpha2Error> {
    if pixels.bit_depth == BitDepth::Ten && intermediate == wgpu::TextureFormat::Rgba8Unorm {
        return Err(Alpha2Error::invalid(
            "10-bit output needs the rgba16float intermediate; this renderer stores 8 bits",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use alpha2_host_core::requests::{AudioQualityRequest, VideoQualityRequest};

    use super::*;

    fn refusal(error: Alpha2Error) -> String {
        match error {
            Alpha2Error::InvalidInput { problems } => problems.join("; "),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_quality_level_resolves_as_on_the_desktop() {
        let tests = std::env::var_os("ALPHA2_TESTS_DIR").map_or_else(
            || std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests"),
            std::path::PathBuf::from,
        );
        let table: Value = serde_json::from_str(
            &std::fs::read_to_string(tests.join("cases/video-rate-table.json")).expect("table"),
        )
        .expect("json");
        let cases = table["cases"].as_array().expect("cases");
        assert_ne!(cases.len(), 0);
        for case in cases {
            let codec: VideoCodec = serde_json::from_value(case["codec"].clone()).expect("codec");
            let size = |key: &str| u32::try_from(case[key].as_u64().expect("size")).expect("u32");
            let rate = |key: &str| {
                u32::try_from(case["frameRate"][key].as_u64().expect("rate")).expect("u32")
            };
            let resolved = video_rate(
                Some(&VideoQuality::Level {
                    level: case["level"].as_str().expect("level").to_owned(),
                }),
                codec,
                (size("width"), size("height")),
                FrameRate::new(rate("num"), rate("den")).expect("rate"),
            )
            .expect("resolves");
            let expected = &case["expected"];
            assert_eq!(
                resolved.control.bitrate,
                expected["bitrate"].as_u64().expect("bitrate"),
                "{case}"
            );
            assert_eq!(resolved.control.mode.as_str(), expected["mode"], "{case}");
            assert_eq!(
                resolved.control.quantizer.map(u64::from),
                expected["quantizer"].as_u64(),
                "{case}"
            );
        }
        for codec in [AudioCodec::Aac, AudioCodec::Opus] {
            for level in QualityLevel::ALL {
                let desktop = match AudioQualityRequest::from_json(&json!(level.as_str())) {
                    Ok(AudioQualityRequest::Level(level)) => {
                        alpha2_media::resolve_audio_bitrate(codec, level)
                    }
                    other => panic!("{other:?}"),
                };
                let mobile = audio_rate(
                    Some(&AudioQuality::Level {
                        level: level.as_str().to_owned(),
                    }),
                    codec,
                )
                .expect("resolves");
                assert_eq!(mobile.bitrate, desktop);
            }
        }
    }

    #[test]
    fn an_explicit_rate_is_taken_as_the_desktop_takes_it() {
        let rate = FrameRate::new(30, 1).expect("rate");
        let explicit = VideoQuality::Explicit {
            bitrate: 4_000_000,
            mode: Some("constant".into()),
            quantizer: Some(30),
        };
        let desktop = VideoQualityRequest::from_json(
            &json!({"bitrate": 4_000_000, "mode": "constant", "quantizer": 30}),
        )
        .expect("desktop");
        let mobile =
            video_rate(Some(&explicit), VideoCodec::Hevc, (1280, 720), rate).expect("mobile");
        assert_eq!(desktop, VideoQualityRequest::Explicit(mobile.control));
        assert_eq!(mobile.level, None);
        let audio = audio_rate(
            Some(&AudioQuality::Explicit { bitrate: 96_000 }),
            AudioCodec::Aac,
        )
        .expect("audio");
        assert_eq!(audio.bitrate, 96_000);
    }

    #[test]
    fn a_bad_quality_is_refused_with_the_desktops_message() {
        let rate = FrameRate::new(30, 1).expect("rate");
        let video_cases = [
            (
                VideoQuality::Level {
                    level: "best".into(),
                },
                json!("best"),
            ),
            (
                VideoQuality::Explicit {
                    bitrate: 0,
                    mode: None,
                    quantizer: None,
                },
                json!({"bitrate": 0}),
            ),
            (
                VideoQuality::Explicit {
                    bitrate: 1_000_000,
                    mode: Some("average".into()),
                    quantizer: None,
                },
                json!({"bitrate": 1_000_000, "mode": "average"}),
            ),
            (
                VideoQuality::Explicit {
                    bitrate: 1_000_000,
                    mode: None,
                    quantizer: Some(MAX_QUANTIZER + 1),
                },
                json!({"bitrate": 1_000_000, "quantizer": MAX_QUANTIZER + 1}),
            ),
        ];
        for (mobile, desktop) in video_cases {
            let desktop = VideoQualityRequest::from_json(&desktop).expect_err("desktop refuses");
            let mobile = video_rate(Some(&mobile), VideoCodec::H264, (640, 360), rate)
                .expect_err("mobile refuses");
            assert_eq!(refusal(mobile), desktop);
        }
        let audio_cases = [
            (
                AudioQuality::Level {
                    level: "loud".into(),
                },
                json!("loud"),
            ),
            (AudioQuality::Explicit { bitrate: 0 }, json!({"bitrate": 0})),
        ];
        for (mobile, desktop) in audio_cases {
            let desktop = AudioQualityRequest::from_json(&desktop).expect_err("desktop refuses");
            let mobile = audio_rate(Some(&mobile), AudioCodec::Aac).expect_err("mobile refuses");
            assert_eq!(refusal(mobile), desktop);
        }
    }

    #[test]
    fn the_pixel_corpus_resolves_through_the_mobile_request() {
        let tests = std::env::var_os("ALPHA2_TESTS_DIR").map_or_else(
            || std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests"),
            std::path::PathBuf::from,
        );
        let corpus: Value = serde_json::from_str(
            &std::fs::read_to_string(tests.join("cases/export-container-corpus.json"))
                .expect("corpus"),
        )
        .expect("json");
        let cases = corpus["pixels"].as_array().expect("cases");
        let mut opaque = 0;
        for case in cases.iter().filter(|case| case["alpha"] == false) {
            opaque += 1;
            let codec: VideoCodec = case["codec"]
                .as_str()
                .expect("codec")
                .parse()
                .expect("codec");
            let container: Container = case["container"]
                .as_str()
                .expect("container")
                .parse()
                .expect("container");
            let bits = case["bitDepth"]
                .as_u64()
                .map(|bits| u8::try_from(bits).expect("bits"));
            let resolved = pixels(codec, container, bits);
            match (&case["ok"], &case["error"]) {
                (Value::String(planar), Value::Null) => {
                    let layout = resolved.expect("resolves");
                    let expected = if planar == "yuv420p10le" {
                        "p010le"
                    } else {
                        planar.as_str()
                    };
                    assert_eq!(layout.ffmpeg_name(), expected, "{case}");
                }
                (Value::Null, Value::String(error)) => {
                    assert_eq!(error, "bit-depth-unsupported", "{case}");
                    assert!(
                        refusal(resolved.expect_err("refused")).starts_with("bitDepth: "),
                        "{case}"
                    );
                }
                _ => panic!("a case is ok or an error: {case}"),
            }
        }
        assert_ne!(opaque, 0);
        assert_eq!(
            refusal(pixels(VideoCodec::Hevc, Container::Mp4, Some(12)).expect_err("12 bits")),
            "bitDepth: 12 is not 8 or 10"
        );
    }

    #[test]
    fn ten_bits_are_refused_from_an_eight_bit_intermediate() {
        let ten = pixels(VideoCodec::Hevc, Container::Mp4, Some(10)).expect("10-bit HEVC");
        let eight = pixels(VideoCodec::Hevc, Container::Mp4, None).expect("8-bit HEVC");
        assert_eq!(eight, PixelLayout::YUV420P);
        check_intermediate(ten, wgpu::TextureFormat::Rgba16Float).expect("half float holds it");
        check_intermediate(eight, wgpu::TextureFormat::Rgba8Unorm).expect("8 bits hold 8 bits");
        assert!(
            refusal(check_intermediate(ten, wgpu::TextureFormat::Rgba8Unorm).expect_err("refused"))
                .contains("rgba16float")
        );
    }

    #[test]
    fn a_loudness_target_is_refused_as_the_desktop_refuses_it() {
        let target = |target_lufs, true_peak_ceiling_dbtp| LoudnessTarget {
            target_lufs,
            true_peak_ceiling_dbtp,
        };
        assert_eq!(loudness(None, false, false).expect("none"), None);
        let resolved = loudness(Some(target(-16.0, None)), true, true)
            .expect("resolves")
            .expect("a target");
        let desktop =
            alpha2_host_core::requests::LoudnessRequest::from_json(&json!({"targetLufs": -16.0}))
                .expect("desktop");
        assert_eq!(
            resolved.target_lufs.to_bits(),
            desktop.target_lufs.to_bits()
        );
        assert_eq!(
            resolved.true_peak_ceiling_dbtp.to_bits(),
            desktop.true_peak_ceiling_dbtp.to_bits()
        );
        for (mobile, desktop) in [
            (target(-70.0, None), json!({"targetLufs": -70.0})),
            (
                target(-16.0, Some(1.0)),
                json!({"targetLufs": -16.0, "truePeakCeilingDbtp": 1.0}),
            ),
        ] {
            let desktop = alpha2_host_core::requests::LoudnessRequest::from_json(&desktop)
                .expect_err("desktop refuses");
            let mobile = loudness(Some(mobile), true, true).expect_err("mobile refuses");
            assert_eq!(refusal(mobile), desktop);
        }
        assert!(
            refusal(loudness(Some(target(-16.0, None)), false, true).expect_err("no audio"))
                .contains("includeAudio")
        );
        assert!(
            refusal(loudness(Some(target(-16.0, None)), true, false).expect_err("silent"))
                .contains("no source the project uses is audible")
        );
    }

    #[test]
    fn an_absent_rate_is_the_projects_and_a_zero_one_is_refused() {
        let project = FrameRate::new(25, 1).expect("rate");
        assert_eq!(frame_rate(None, project).expect("project's"), project);
        assert_eq!(
            frame_rate(Some(FrameRateValue { num: 24, den: 1 }), project).expect("asked"),
            FrameRate::new(24, 1).expect("rate")
        );
        let refused =
            frame_rate(Some(FrameRateValue { num: 0, den: 1 }), project).expect_err("refused");
        assert!(refusal(refused).starts_with("frameRate: "));
    }
}
