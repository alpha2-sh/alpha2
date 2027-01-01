//! The `processPlugin` request.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use alpha2_engine::extract::RequestInput;
use serde::Deserialize;

use super::RequestError;
use super::extract::PluginRequest;
use super::media::{ExportMedia, ProjectJson, ProxyRequest};
use alpha2_engine::effect_request::EffectRequest;
use alpha2_host_media::partial::{TakenNames, claimed_names};

/// A `processPlugin` request.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessPluginHostRequest {
    /// Always the protocol version.
    pub protocol_version: u32,
    /// The caller's id for the request.
    pub request_id: String,
    /// Always `processPlugin`.
    pub operation: String,
    /// The frame's attachment list, read with the frame.
    #[serde(default, rename = "attachments")]
    _attachments: serde::de::IgnoredAny,
    /// The project the processor reads.
    pub project: ProjectJson,
    /// Originals by source ID.
    pub assets: HashMap<String, super::MediaLocation>,
    /// Proxies by source ID.
    #[serde(default)]
    pub proxies: HashMap<String, Vec<ProxyRequest>>,
    /// Image sequence frames by source ID, in project order; `null` where the sequence has a gap.
    #[serde(default)]
    pub frames: HashMap<String, Vec<Option<PathBuf>>>,
    /// Files an SVG or a Lottie file names, by source ID and then by locator.
    #[serde(default)]
    pub resources: HashMap<String, HashMap<String, super::MediaLocation>>,
    /// Whether a remote original whose project records a content hash is read whole and hashed.
    #[serde(rename = "remoteContentHash", default)]
    pub remote_content_hash: super::RemoteContentHash,
    /// Which media the processor reads.
    #[serde(default)]
    pub media: ExportMedia,
    /// Lookup tables of runtime effects, by name.
    #[serde(default)]
    pub effect_assets: HashMap<String, PathBuf>,
    /// Font files, in fallback order.
    #[serde(rename = "fonts", default)]
    pub font_files: Vec<PathBuf>,
    /// Runtime effects the project's clips name.
    #[serde(default)]
    pub effects: Vec<EffectRequest>,
    /// The processor plugin the host fetches and runs.
    pub plugin: PluginRequest,
    /// What the processor reads.
    pub input: RequestInput,
    /// Parameters passed to the processor plugin.
    #[serde(default)]
    pub params: serde_json::Map<String, serde_json::Value>,
    /// Absolute output file path for each requested output name.
    pub outputs: BTreeMap<String, PathBuf>,
    /// Replace existing regular output files; refused when `false`.
    #[serde(default)]
    pub overwrite: bool,
}

impl ProcessPluginHostRequest {
    /// Validates operation name, output paths, and non-URL fields.
    ///
    /// # Errors
    /// `INVALID_REQUEST` for another operation, empty `outputs`, empty or relative output paths,
    /// duplicate output paths, or URL-shaped local path fields.
    pub fn check(&self) -> Result<(), RequestError> {
        if self.operation != "processPlugin" {
            return Err(RequestError::invalid_request(
                "invalid request: the operation is not `processPlugin`",
            ));
        }
        if self.outputs.is_empty() {
            return Err(RequestError::invalid_request(
                "a processPlugin request needs at least one entry in `outputs`",
            ));
        }
        let mut taken = TakenNames::default();
        for (name, path) in &self.outputs {
            if name.is_empty() {
                return Err(RequestError::invalid_request(
                    "outputs names must not be empty",
                ));
            }
            super::refuse_url("outputs", path)?;
            if path.as_os_str().is_empty() || !path.is_absolute() {
                return Err(RequestError::invalid_request(format!(
                    "outputs.{name} must be a non-empty absolute path"
                )));
            }
            taken.take(&claimed_names(path)).map_err(|shared| {
                RequestError::invalid_request(format!(
                    "outputs.{name} targets the same path as another output: {shared}"
                ))
            })?;
        }
        super::refuse_urls(
            &self.proxies,
            &self.frames,
            &self.effect_assets,
            &self.font_files,
        )
    }
}
