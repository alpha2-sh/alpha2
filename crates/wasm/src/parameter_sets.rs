//! Headers of video streams and tracks read by `alpha2-container`.

use alpha2_container::parameter_sets::{HeaderCodec, stream_facts};
use alpha2_media::ChromaLocation;
use wasm_bindgen::prelude::*;

/// What the headers of a stream of `codec` (a `WebCodecs` codec string) declare, read from its
/// `avcC`, `hvcC` or `av1C` `description` or else its `first_packet`, either empty when missing.
/// JSON `{"chromaSiting"?, "sampleAspect"?: {"num", "den"}, "visible"?: {"left", "width", "height"},
/// "needsPacket"?: true}`; a field nothing declares, and every field of another codec, is left out.
/// `needsPacket` says that `first_packet` is missing and tells the sequence header: `description` has
/// none, or lists several.
#[wasm_bindgen(js_name = videoStreamFacts)]
#[must_use]
pub fn video_stream_facts(codec: &str, description: &[u8], first_packet: &[u8]) -> String {
    let family = codec.split('.').next().unwrap_or_default();
    let codec = match family.to_ascii_lowercase().as_str() {
        "avc" | "avc1" | "avc3" => HeaderCodec::H264,
        "hevc" | "hvc1" | "hev1" => HeaderCodec::Hevc,
        "av1" | "av01" => HeaderCodec::Av1,
        _ => return "{}".to_owned(),
    };
    let facts = stream_facts(codec, description, first_packet);
    let mut answer = serde_json::Map::new();
    if let Some(location) = facts.chroma_location {
        let siting = match location {
            ChromaLocation::Left => "left",
            ChromaLocation::Center => "center",
            ChromaLocation::TopLeft => "top-left",
            ChromaLocation::Unspecified => "unspecified",
        };
        answer.insert("chromaSiting".to_owned(), siting.into());
    }
    if let Some(aspect) = facts.sample_aspect_ratio {
        answer.insert(
            "sampleAspect".to_owned(),
            serde_json::json!({ "num": aspect.num, "den": aspect.den }),
        );
    }
    if let Some(area) = facts.visible {
        answer.insert(
            "visible".to_owned(),
            serde_json::json!({ "left": area.x, "width": area.width, "height": area.height }),
        );
    }
    if facts.needs_packet {
        answer.insert("needsPacket".to_owned(), true.into());
    }
    serde_json::Value::Object(answer).to_string()
}

/// What the container hides at each side of a video track's pictures, beside what the codec itself
/// crops. `kind` is `"mp4"` with the payload of the track's `stsd` box, or `"matroska"` with that of
/// its `TrackEntry`.
///
/// JSON `{"top", "bottom", "left", "right", "sampleAspect"?: {"num", "den"}}`, or `undefined` when
/// it hides nothing. `sampleAspect` is given for Matroska, whose display size is that of the
/// cropped picture.
#[wasm_bindgen(js_name = containerCrop)]
#[must_use]
pub fn container_crop(kind: &str, header: &[u8]) -> Option<String> {
    let (crop, aspect) = match kind {
        "mp4" => (alpha2_container::mp4_video_crop(header)?, None),
        "matroska" => {
            let (crop, aspect) = alpha2_container::matroska_video_crop(header)?;
            let (num, den) = aspect.map_or((1, 1), |aspect| (aspect.num, aspect.den));
            (crop, Some(serde_json::json!({ "num": num, "den": den })))
        }
        _ => return None,
    };
    let mut answer = serde_json::json!({
        "top": crop.top,
        "bottom": crop.bottom,
        "left": crop.left,
        "right": crop.right,
    });
    if let Some(aspect) = aspect {
        answer["sampleAspect"] = aspect;
    }
    Some(answer.to_string())
}
