//! Video stream headers read by `alpha2-container`.

use alpha2_container::parameter_sets::{HeaderCodec, stream_facts};
use alpha2_media::ChromaLocation;
use wasm_bindgen::prelude::*;

/// What the headers of a stream of `codec` (a `WebCodecs` codec string) declare, read from its
/// `avcC`, `hvcC` or `av1C` `description` or else its `first_packet`, either empty when missing.
/// JSON `{"chromaSiting"?, "sampleAspect"?: {"num", "den"}, "visibleSize"?: {"width", "height"},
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
    if let Some((width, height)) = facts.visible {
        answer.insert(
            "visibleSize".to_owned(),
            serde_json::json!({ "width": width, "height": height }),
        );
    }
    if facts.needs_packet {
        answer.insert("needsPacket".to_owned(), true.into());
    }
    serde_json::Value::Object(answer).to_string()
}
