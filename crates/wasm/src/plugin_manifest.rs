//! Plugin manifests, descriptors and modules for the web, checked by the engine as natively.

use alpha2_engine::extract::{
    Descriptor, ManifestError, ModuleError, PluginManifest, capped_plugin_module,
};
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

fn read_output_caps(text: &str) -> Result<String, BindingError> {
    let descriptor: Descriptor = serde_json::from_str(text).map_err(|error| {
        BindingError::new(
            Code::INVALID_INPUT,
            format!("the descriptor does not parse: {error}"),
        )
    })?;
    serde_json::to_string(&descriptor.output_caps())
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

/// What one plugin call may emit to each output of a descriptor, as a JSON array of
/// `{ name, items, kind }` in the order of `outputs`. `kind` is `sample`, `word`, `interval`,
/// `audio` or `video_matte`.
///
/// # Errors
/// `INVALID_INPUT` for text that is not a descriptor.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(js_name = pluginOutputCaps)]
pub fn plugin_output_caps(text: &str) -> Result<String, JsValue> {
    read_output_caps(text).map_err(JsValue::from)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a float-to-integer cast saturates and takes NaN as zero"
)]
fn whole_bytes(value: f64) -> u64 {
    value as u64
}

fn prepare_module(bytes: &[u8], memory_bytes: f64) -> Result<Vec<u8>, BindingError> {
    capped_plugin_module(bytes, whole_bytes(memory_bytes)).map_err(|error| {
        let code = match error {
            ModuleError::Unsupported(_) => Code::PluginUnsupportedFeature,
            ModuleError::Limit(_) => Code::PluginLimit,
            _ => Code::PluginLoadFailed,
        };
        BindingError::new(code, error.message())
    })
}

/// Checks a plugin's wasm module as every native loader does and returns it with its memory and
/// table maxima written down to the caps, `memoryBytes` and 1,048,576 table elements, so growth
/// past a cap fails inside the module. A smaller maximum the module declares is kept.
///
/// # Errors
/// `PLUGIN_UNSUPPORTED_FEATURE` for a feature plugins may not use or an import other than the
/// `alpha2` host functions; `PLUGIN_LOAD_FAILED` for bytes that are not a valid module;
/// `PLUGIN_LIMIT` for a memory that starts past `memoryBytes` or tables that start past the
/// element bound.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(js_name = preparePluginModule)]
pub fn prepare_plugin_module(bytes: &[u8], memory_bytes: f64) -> Result<Vec<u8>, JsValue> {
    prepare_module(bytes, memory_bytes).map_err(JsValue::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alpha2_engine::extract::fixtures::WasmPluginModule;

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

    #[test]
    fn output_caps_name_each_outputs_kind_and_most_records() {
        let mut descriptor = complete()["descriptor"].clone();
        descriptor["outputs"] = serde_json::json!([
            { "name": "at", "kind": "points", "channels": ["a", "b"] },
            { "name": "said", "kind": "words" },
            { "name": "mask", "kind": "video_matte", "format": "luma8" },
        ]);
        let caps = read_output_caps(&descriptor.to_string()).expect("caps");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&caps).expect("json"),
            serde_json::json!([
                { "name": "at", "items": alpha2_model::MAX_DATA_VALUES / 4, "kind": "sample" },
                { "name": "said", "items": alpha2_model::MAX_DATA_WORDS, "kind": "word" },
                { "name": "mask", "items": 65_536, "kind": "video_matte" },
            ])
        );
        let refused = read_output_caps("{}").expect_err("not a descriptor");
        assert_eq!(refused.code, Code::INVALID_INPUT);
    }

    #[test]
    fn a_module_takes_the_plugin_load_codes_and_the_memory_cap() {
        let plain = WasmPluginModule::default().bytes();
        let shared = WasmPluginModule {
            memory: vec![0x01, 0x03, 0x01, 0x01],
            ..WasmPluginModule::default()
        }
        .bytes();
        let capped = prepare_module(&plain, f64::from(1 << 20)).expect("capped");
        let expected = WasmPluginModule {
            memory: vec![0x01, 0x01, 0x01, 0x10],
            ..WasmPluginModule::default()
        }
        .bytes();
        assert_eq!(capped, expected);
        let refused = prepare_module(&shared, f64::from(1 << 20)).expect_err("shared");
        assert_eq!(refused.code.as_str(), "PLUGIN_UNSUPPORTED_FEATURE");
        let refused = prepare_module(b"nope", f64::from(1 << 20)).expect_err("garbage");
        assert_eq!(refused.code.as_str(), "PLUGIN_LOAD_FAILED");
        for memory_bytes in [0.0, -1.0, f64::NAN, 65_535.9] {
            let refused = prepare_module(&plain, memory_bytes).expect_err("no page");
            assert_eq!(refused.code.as_str(), "PLUGIN_LIMIT", "{memory_bytes}");
            assert!(!refused.fatal());
        }
        assert!(prepare_module(&plain, 65_536.0).is_ok());
    }
}
