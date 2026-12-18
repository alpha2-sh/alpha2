//! Plugin manifests and descriptors for the web, read by the engine's reader as natively.

use alpha2_engine::extract::{Descriptor, ManifestError, PluginManifest};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

use crate::error::{BindingError, Code};

fn read_manifest(text: &str) -> Result<String, BindingError> {
    let manifest = PluginManifest::from_json(text).map_err(|error| {
        let code = match error {
            ManifestError::UnsupportedAbi(_) => Code::PluginAbiUnsupported,
            _ => Code::PluginLoadFailed,
        };
        BindingError::new(code, error.to_string())
    })?;
    serde_json::to_string(&manifest)
        .map_err(|error| BindingError::new(Code::ALPHA2_ERROR, error.to_string()))
}

fn read_descriptor(text: &str) -> Result<String, BindingError> {
    let descriptor: Descriptor = serde_json::from_str(text).map_err(|error| {
        BindingError::new(
            Code::INVALID_INPUT,
            format!("the artifact's descriptor does not parse: {error}"),
        )
    })?;
    serde_json::to_string(&descriptor)
        .map_err(|error| BindingError::new(Code::ALPHA2_ERROR, error.to_string()))
}

/// Reads and checks a plugin manifest given as text, as every native loader does, and returns
/// it as the engine's canonical JSON: the descriptor's defaults filled in, `null` options left
/// out.
///
/// # Errors
/// `PLUGIN_ABI_UNSUPPORTED` for another `abi`, checked first; `PLUGIN_LOAD_FAILED` for text
/// past the manifest limit, text that is not JSON, or a manifest that breaks a rule.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(js_name = parsePluginManifest)]
pub fn parse_plugin_manifest(text: &str) -> Result<String, JsValue> {
    read_manifest(text).map_err(JsValue::from)
}

/// Reads the descriptor an artifact's `describe()` returns, as the native loaders read it, and
/// returns it as the engine's canonical JSON.
///
/// # Errors
/// `INVALID_INPUT` for text that is not a descriptor.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(js_name = pluginDescriptor)]
pub fn plugin_descriptor(text: &str) -> Result<String, JsValue> {
    read_descriptor(text).map_err(JsValue::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete() -> serde_json::Value {
        let corpus: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../../tests/cases/plugin-manifest-corpus.json"
        ))
        .expect("the corpus is JSON");
        corpus
            .into_iter()
            .find(|case| case["name"] == "complete")
            .expect("complete case")["manifest"]
            .clone()
    }

    #[test]
    fn a_manifest_reads_as_its_canonical_json() {
        let manifest = complete();
        let read = read_manifest(&manifest.to_string()).expect("manifest");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&read).expect("json"),
            manifest
        );
    }

    #[test]
    fn a_refused_manifest_takes_the_plugin_load_codes() {
        let mut later = complete();
        later["abi"] = "alpha2-plugin/2".into();
        let refused = read_manifest(&later.to_string()).expect_err("another abi");
        assert_eq!(refused.code.as_str(), "PLUGIN_ABI_UNSUPPORTED");
        assert!(
            refused.message.contains("alpha2-plugin/2"),
            "{}",
            refused.message
        );

        let text = complete()
            .to_string()
            .replace("\"bytes\":4", "\"bytes\":4.0");
        let refused = read_manifest(&text).expect_err("a float for an integer");
        assert_eq!(refused.code.as_str(), "PLUGIN_LOAD_FAILED");
        assert!(refused.message.starts_with("invalid plugin manifest: "));

        let mut query = complete();
        query["artifacts"][0]["url"] = "silence.wasm?v=1".into();
        let refused = read_manifest(&query.to_string()).expect_err("a query");
        assert_eq!(refused.code.as_str(), "PLUGIN_LOAD_FAILED");
        assert!(!refused.fatal());
    }

    #[test]
    fn a_descriptor_reads_with_its_defaults_filled_in() {
        let mut descriptor = complete()["descriptor"].clone();
        let canonical = descriptor.clone();
        descriptor
            .as_object_mut()
            .expect("object")
            .remove("params_schema");
        let read = read_descriptor(&descriptor.to_string()).expect("descriptor");
        let read: serde_json::Value = serde_json::from_str(&read).expect("json");
        assert_eq!(read["params_schema"], serde_json::json!({}));
        assert_eq!(read["outputs"], canonical["outputs"]);

        let refused = read_descriptor("{\"id\":\"a.b\"}").expect_err("not a descriptor");
        assert_eq!(refused.code, Code::INVALID_INPUT);
        assert!(
            refused
                .message
                .starts_with("the artifact's descriptor does not parse: "),
            "{}",
            refused.message
        );
    }
}
