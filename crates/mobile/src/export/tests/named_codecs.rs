use alpha2_container::TrackInfo;
use alpha2_host_media::video_stream::{BackendError, VideoDecodeBackend};

use super::cut_off::{Gray, Reads, exported_with};
use super::*;

struct SoftwareOnly;

impl VideoBackends for SoftwareOnly {
    fn open(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        if kind == BackendKind::Hardware {
            return Err(BackendError::Unsupported("profile 110".into()));
        }
        Gray.open(track, kind)
    }
}

fn exported(encoders: Encoders, decoders: Arc<dyn VideoBackends>) -> serde_json::Value {
    let file = "h264-pcm-index-first.mov";
    exported_with(&Arc::new(encoders), decoders, file, (0, 1), Reads::Pictures).expect(file)
}

#[test]
fn an_export_that_decoded_in_software_says_why() {
    let report = exported(Encoders::default(), Arc::new(Gray));
    assert_eq!(
        report["decoders"],
        json!([{"source": "s", "component": "gray", "hardware": true, "fallbacks": []}])
    );
    assert_eq!(report["videoEncoderFallbacks"], json!([]));
    let report = exported(Encoders::default(), Arc::new(SoftwareOnly));
    assert_eq!(
        report["decoders"],
        json!([{"source": "s", "component": "gray", "hardware": false, "fallbacks": [
            {"component": null, "kind": "hardware",
                "reason": BackendError::Unsupported("profile 110".into()).to_string()}]}])
    );
}

#[test]
fn an_export_names_the_encoders_it_moved_past() {
    let encoders = Encoders {
        refused: vec![EncoderRefusal {
            encoder: "first".into(),
            hardware_accelerated: true,
            kind: OpenFailureKind::Unsuitable,
            reason: "64x48 is below its minimum".into(),
        }],
        hardware_fails_at: Some(5),
        ..Encoders::default()
    };
    let report = exported(encoders, Arc::new(Gray));
    let fallbacks = report["videoEncoderFallbacks"].as_array().expect("a list");
    assert_eq!(fallbacks.len(), 2, "{fallbacks:?}");
    assert_eq!(fallbacks[0]["reason"], "encode-failed");
    assert_eq!(fallbacks[0]["hardwareAccelerated"], true);
    assert_eq!(
        fallbacks[1],
        json!({"encoder": "first", "hardwareAccelerated": true, "kind": "unsuitable",
            "reason": "open-failed", "detail": "64x48 is below its minimum"})
    );
}
