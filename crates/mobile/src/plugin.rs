//! Runs plugins an app bundles, a manifest and its files inside the app, checked against their
//! pinned hashes. App stores forbid downloading code, so nothing is fetched and every URL in the
//! manifest must be relative to it. [`Plugin::load`] runs only wasm; [`Plugin::load_bundled`] also
//! runs bundled Android `cdylib` and statically linked iOS `staticlib` artifacts.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use alpha2_engine::extract::{
    ArtifactKind, MAX_MANIFEST_BYTES, PluginArtifact, PluginKind, PluginManifest, Reference,
    WASM_TARGET, reference,
};
#[cfg(feature = "linked-plugins")]
pub use alpha2_host_plugins::LinkedPluginEntry;
use alpha2_host_plugins::{
    Fetch, Fetched, GpuEnvironment, GpuPolicy, GpuProbe, Isolation, LoadRequest, PluginError,
    PluginExtractor, Policy, ResourceRoot, TARGET, codes, load, parse_manifest, select, sha256_hex,
};
pub use alpha2_host_plugins::{PluginV1, StaticPluginRegistry, register_static_plugin};

use crate::error::Alpha2Error;
use crate::extract::{ExtractRequest, ExtractionHandle, Run, RunExtractor};
use crate::run_progress::RunProgress;
use crate::session::{Alpha2, RendererMode};

pub(crate) fn plugin_error(error: PluginError) -> Alpha2Error {
    if error.code == alpha2_host_plugins::CANCELLED {
        return Alpha2Error::Aborted;
    }
    Alpha2Error::Failed {
        details: error
            .details
            .map(|details| serde_json::Value::Object(details).to_string()),
        code: error.code.into(),
        reason: error.message,
    }
}

impl Run for PluginExtractor {
    fn made_by(&self) -> Option<alpha2_model::MadeByPlugin> {
        Some(PluginExtractor::made_by(self))
    }
}

fn relative_url(url: &str) -> Result<&str, PluginError> {
    match reference(url) {
        Ok(Reference::Relative(path)) if !path.contains(['?', '#']) => Ok(path),
        _ => Err(PluginError::new(
            codes::FETCH_FAILED,
            format!("{url}: apps bundle their plugins, so only paths under the manifest are read"),
        )),
    }
}

fn resolve_under(base: &Path, rel: &str, url: &str) -> Result<PathBuf, PluginError> {
    let joined = base.join(rel);
    let canonical = std::fs::canonicalize(&joined)
        .map_err(|error| PluginError::new(codes::FETCH_FAILED, format!("{url}: {error}")))?;
    let canonical_base = std::fs::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
    if !canonical.starts_with(&canonical_base) {
        return Err(PluginError::new(
            codes::FETCH_FAILED,
            format!("{url}: apps bundle their plugins, so only paths under the manifest are read"),
        ));
    }
    Ok(canonical)
}

fn resolve_native_under(native_dir: &Path, rel: &str, url: &str) -> Result<PathBuf, PluginError> {
    match resolve_under(native_dir, rel, url) {
        Ok(path) => Ok(path),
        Err(first_error) => {
            let Some(file_name) = Path::new(rel).file_name().and_then(OsStr::to_str) else {
                return Err(first_error);
            };
            if file_name == rel {
                return Err(first_error);
            }
            resolve_under(native_dir, file_name, url)
        }
    }
}

pub(crate) struct Bundled {
    directory: PathBuf,
    native_dir: Option<PathBuf>,
    native_artifact_url: Option<String>,
}

#[cfg(test)]
impl Bundled {
    const fn manifest_only(directory: PathBuf) -> Self {
        Self {
            directory,
            native_dir: None,
            native_artifact_url: None,
        }
    }
}

impl Fetch for Bundled {
    fn fetch(&mut self, url: &str, _sha256: &str, _bytes: u64) -> Result<Fetched, PluginError> {
        let rel = relative_url(url)?;
        let path = match (&self.native_dir, self.native_artifact_url.as_deref()) {
            (Some(native_dir), Some(native_url)) if native_url == url => {
                resolve_native_under(native_dir, rel, url)?
            }
            _ => resolve_under(&self.directory, rel, url)?,
        };
        Ok(Fetched { path })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BundledPlatform {
    Android,
    Ios,
    Host,
}

impl BundledPlatform {
    const fn current() -> Self {
        if cfg!(target_os = "android") {
            Self::Android
        } else if cfg!(target_os = "ios") {
            Self::Ios
        } else {
            Self::Host
        }
    }
}

fn probed_gpu() -> GpuEnvironment {
    static GPU: OnceLock<GpuEnvironment> = OnceLock::new();
    *GPU.get_or_init(|| {
        let info = pollster::block_on(alpha2_gpu::probe_plugin_gpu(None));
        GpuEnvironment::from_parts(info.allowed, info.adapter_class.into(), info.backend.into())
    })
}

fn wasm_policy() -> Policy {
    Policy {
        force_wasm: true,
        resource_root: ResourceRoot::Any,
        gpu_policy: GpuPolicy::Off,
        gpu: GpuProbe::unavailable(),
        ..Policy::default()
    }
}

fn native_policy_with_probe(gpu: GpuProbe) -> Policy {
    Policy {
        allow_native: true,
        force_wasm: false,
        isolation: Isolation::InProcess,
        resource_root: ResourceRoot::Any,
        gpu_policy: GpuPolicy::Auto,
        gpu,
        ..Policy::default()
    }
}

fn native_policy() -> Policy {
    native_policy_with_probe(GpuProbe::lazy(probed_gpu))
}

fn ios_native_policy() -> Policy {
    Policy {
        allow_native: true,
        force_wasm: false,
        isolation: Isolation::InProcess,
        resource_root: ResourceRoot::Any,
        gpu_policy: GpuPolicy::Off,
        gpu: GpuProbe::fixed(GpuEnvironment::unavailable()),
        ..Policy::default()
    }
}

fn cdylib_available(url: &str, manifest_dir: &Path, native_dir: Option<&Path>) -> bool {
    let Ok(rel) = relative_url(url) else {
        return false;
    };
    match native_dir {
        Some(dir) => resolve_native_under(dir, rel, url).is_ok(),
        None => resolve_under(manifest_dir, rel, url).is_ok(),
    }
}

fn no_artifact_error(manifest: &PluginManifest, target: &str) -> PluginError {
    let offered = manifest
        .artifacts
        .iter()
        .map(|artifact| format!("{} ({:?})", artifact.target, artifact.kind).to_lowercase())
        .collect::<Vec<_>>();
    PluginError::new(
        codes::NO_ARTIFACT,
        format!(
            "{} has no artifact for {target} and no wasm artifact; it offers {}",
            manifest.id,
            offered.join(", ")
        ),
    )
}

#[cfg(test)]
fn select_bundled_policy(
    manifest: &PluginManifest,
    target: &str,
    platform: BundledPlatform,
    manifest_dir: &Path,
    native_dir: Option<&Path>,
) -> Result<(Policy, Option<String>), PluginError> {
    select_bundled_policy_with_probe(
        manifest,
        target,
        platform,
        manifest_dir,
        native_dir,
        native_policy,
    )
}

fn select_bundled_policy_with_probe(
    manifest: &PluginManifest,
    target: &str,
    platform: BundledPlatform,
    manifest_dir: &Path,
    native_dir: Option<&Path>,
    make_native_policy: impl FnOnce() -> Policy,
) -> Result<(Policy, Option<String>), PluginError> {
    let has_wasm = manifest.artifact(WASM_TARGET, ArtifactKind::Wasm).is_some();
    let has_staticlib = manifest.artifact(target, ArtifactKind::Staticlib).is_some()
        && StaticPluginRegistry::global().contains(&manifest.id, target);
    let cdylib = manifest.artifact(target, ArtifactKind::Cdylib);

    match platform {
        BundledPlatform::Ios => {
            if has_staticlib {
                Ok((ios_native_policy(), None))
            } else if has_wasm {
                Ok((wasm_policy(), None))
            } else if cdylib.is_some() {
                Err(PluginError::new(
                    codes::NATIVE_REFUSED,
                    format!(
                        "{} has only a dynamic native artifact for {target}; iOS runs staticlib \
                         or wasm plugins",
                        manifest.id
                    ),
                ))
            } else {
                Err(no_artifact_error(manifest, target))
            }
        }
        BundledPlatform::Android => {
            if let Some(artifact) = cdylib {
                if cdylib_available(&artifact.url, manifest_dir, native_dir) || !has_wasm {
                    return Ok((make_native_policy(), Some(artifact.url.clone())));
                }
                return Ok((wasm_policy(), None));
            }
            if has_staticlib {
                Ok((make_native_policy(), None))
            } else if has_wasm {
                Ok((wasm_policy(), None))
            } else {
                Err(no_artifact_error(manifest, target))
            }
        }
        BundledPlatform::Host => {
            if has_staticlib {
                return Ok((make_native_policy(), None));
            }
            if let Some(artifact) = cdylib {
                if cdylib_available(&artifact.url, manifest_dir, native_dir) || !has_wasm {
                    return Ok((make_native_policy(), Some(artifact.url.clone())));
                }
                return Ok((wasm_policy(), None));
            }
            if has_wasm {
                Ok((wasm_policy(), None))
            } else {
                Err(no_artifact_error(manifest, target))
            }
        }
    }
}

fn parse_supplied(
    supplied: HashMap<String, String>,
) -> Result<BTreeMap<String, PathBuf>, Alpha2Error> {
    let mut slots = BTreeMap::new();
    for (slot, path) in supplied {
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            return Err(Alpha2Error::Failed {
                code: "INVALID_REQUEST".into(),
                reason: format!(
                    "supplied.{slot} is not an absolute path: {}",
                    path.display()
                ),
                details: None,
            });
        }
        slots.insert(slot, path);
    }
    Ok(slots)
}

fn read_manifest(
    manifest_path: &str,
    sha256: &str,
) -> Result<(PluginManifest, String, PathBuf), Alpha2Error> {
    let path = PathBuf::from(manifest_path);
    let canonical = std::fs::canonicalize(&path).map_err(|error| {
        plugin_error(PluginError::new(
            codes::FETCH_FAILED,
            format!("{manifest_path}: {error}"),
        ))
    })?;
    let bytes = alpha2_os::read_regular(&canonical, MAX_MANIFEST_BYTES as u64, || {
        ControlFlow::Continue(())
    })
    .map_err(|error| {
        let why = match error {
            alpha2_os::RegularReadError::TooLong(_) => {
                format!("longer than {MAX_MANIFEST_BYTES} bytes")
            }
            error => error.to_string(),
        };
        plugin_error(PluginError::new(
            codes::FETCH_FAILED,
            format!("{manifest_path}: {why}"),
        ))
    })?;
    let found = sha256_hex(&bytes);
    if found != sha256.to_ascii_lowercase() {
        return Err(plugin_error(PluginError::new(
            codes::HASH_MISMATCH,
            format!("the manifest at {manifest_path} does not match the SHA-256 the app pins"),
        )));
    }
    let text = String::from_utf8(bytes.to_vec()).map_err(|_| {
        plugin_error(PluginError::new(
            codes::LOAD_FAILED,
            "the manifest is not UTF-8",
        ))
    })?;
    let manifest = parse_manifest(&text).map_err(plugin_error)?;
    let directory = canonical
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    Ok((manifest, found, directory))
}

/// The artifact a [`Plugin`] selected for execution.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SelectedArtifact {
    /// The manifest target triple (for example `"wasm32"`, `"aarch64-linux-android"`, or
    /// `"aarch64-apple-ios"`).
    pub target: String,
    /// The artifact kind: `"wasm"`, `"cdylib"`, or `"staticlib"`.
    pub kind: String,
}

impl SelectedArtifact {
    fn from_manifest(artifact: &PluginArtifact) -> Self {
        Self {
            target: artifact.target.clone(),
            kind: match artifact.kind {
                ArtifactKind::Wasm => "wasm",
                ArtifactKind::Cdylib => "cdylib",
                ArtifactKind::Staticlib => "staticlib",
            }
            .to_owned(),
        }
    }
}

/// A bundled plugin, checked and ready to run.
#[derive(uniffi::Object)]
pub struct Plugin {
    manifest: PluginManifest,
    manifest_sha256: String,
    directory: PathBuf,
    native_dir: Option<PathBuf>,
    native_artifact_url: Option<String>,
    supplied: BTreeMap<String, PathBuf>,
    policy: Policy,
    selected_artifact: SelectedArtifact,
}

#[uniffi::export]
impl Plugin {
    /// The plugin whose manifest is the file at `manifest_path`, which has SHA-256 `sha256`. Its
    /// sandboxed wasm artifact runs, in the app's process. `supplied` maps each resource slot the
    /// app fills to the absolute path of a file or directory the app may read; they are checked
    /// when the plugin runs.
    ///
    /// # Errors
    /// `INVALID_REQUEST` for a relative `supplied` path, `PLUGIN_FETCH_FAILED` for an unreadable
    /// manifest, `PLUGIN_HASH_MISMATCH`, `PLUGIN_ABI_UNSUPPORTED` or `PLUGIN_LOAD_FAILED` for a
    /// manifest that is not one, `PLUGIN_NATIVE_REFUSED` for a plugin with no wasm artifact.
    #[uniffi::constructor]
    pub fn load(
        manifest_path: String,
        sha256: String,
        supplied: HashMap<String, String>,
    ) -> Result<Arc<Self>, Alpha2Error> {
        let slots = parse_supplied(supplied)?;
        let (manifest, found, directory) = read_manifest(&manifest_path, &sha256)?;
        let Some(artifact) = manifest.artifact(WASM_TARGET, ArtifactKind::Wasm) else {
            return Err(plugin_error(PluginError::new(
                codes::NATIVE_REFUSED,
                format!(
                    "{} has no wasm artifact; the mobile library runs plugins only as wasm, \
                     never as native code",
                    manifest.id
                ),
            )));
        };
        let selected_artifact = SelectedArtifact::from_manifest(artifact);
        Ok(Arc::new(Self {
            manifest,
            manifest_sha256: found,
            directory,
            native_dir: None,
            native_artifact_url: None,
            supplied: slots,
            policy: wasm_policy(),
            selected_artifact,
        }))
    }

    /// The bundled plugin at `manifest_path` (SHA-256 `sha256`), allowing bundled native execution
    /// on Android (`cdylib` resolved under `native_dir`, typically `nativeLibraryDir`) and iOS
    /// (`staticlib` resolved from [`StaticPluginRegistry`]), falling back to `wasm32` when no
    /// native artifact is bundled.
    ///
    /// On Android, package plugin `.so` files as `lib*.so` under `jniLibs/<abi>/` and enable
    /// native library extraction (`useLegacyPackaging = true` in Gradle or
    /// `android:extractNativeLibs="true"` in `AndroidManifest.xml`) so files exist on disk under
    /// `nativeLibraryDir`. Inspect [`Self::selected_artifact`] to confirm native selection.
    ///
    /// # Errors
    /// `INVALID_REQUEST` for a relative `native_dir` or `supplied` path, `PLUGIN_FETCH_FAILED` for
    /// an unreadable manifest or `native_dir`, `PLUGIN_HASH_MISMATCH`, `PLUGIN_ABI_UNSUPPORTED`,
    /// `PLUGIN_LOAD_FAILED`, `PLUGIN_NATIVE_REFUSED`, or `PLUGIN_NO_ARTIFACT`.
    #[uniffi::constructor]
    pub fn load_bundled(
        manifest_path: String,
        sha256: String,
        native_dir: Option<String>,
        supplied: HashMap<String, String>,
    ) -> Result<Arc<Self>, Alpha2Error> {
        Self::load_bundled_with_probe(manifest_path, sha256, native_dir, supplied, native_policy)
    }

    /// The plugin's id, which its extractor's data records.
    #[must_use]
    pub fn id(&self) -> String {
        self.manifest.id.clone()
    }

    /// The plugin's kind: `"extractor"` or `"processor"`.
    #[must_use]
    pub fn kind(&self) -> String {
        match self.manifest.kind {
            PluginKind::Extractor => "extractor".to_owned(),
            PluginKind::Processor => "processor".to_owned(),
        }
    }

    /// The artifact selected for execution (`target` and `kind`: `"wasm"`, `"cdylib"`, or
    /// `"staticlib"`).
    #[must_use]
    pub fn selected_artifact(&self) -> SelectedArtifact {
        self.selected_artifact.clone()
    }

    /// The plugin's descriptor, as JSON.
    #[must_use]
    pub fn descriptor_json(&self) -> String {
        serde_json::to_string(&self.manifest.descriptor).unwrap_or_default()
    }

    /// What the manifest's `about` says for an interface, as JSON, or `None` without one.
    #[must_use]
    pub fn about_json(&self) -> Option<String> {
        self.manifest
            .about
            .as_ref()
            .and_then(|about| serde_json::to_string(about).ok())
    }
}

impl Plugin {
    fn load_bundled_with_probe(
        manifest_path: String,
        sha256: String,
        native_dir: Option<String>,
        supplied: HashMap<String, String>,
        make_native_policy: impl FnOnce() -> Policy,
    ) -> Result<Arc<Self>, Alpha2Error> {
        let slots = parse_supplied(supplied)?;
        let canonical_native_dir = match native_dir {
            Some(dir) => {
                let path = PathBuf::from(&dir);
                if !path.is_absolute() {
                    return Err(Alpha2Error::Failed {
                        code: "INVALID_REQUEST".into(),
                        reason: format!("native_dir is not an absolute path: {}", path.display()),
                        details: None,
                    });
                }
                let canonical = std::fs::canonicalize(&path).map_err(|error| {
                    plugin_error(PluginError::new(
                        codes::FETCH_FAILED,
                        format!("{dir}: {error}"),
                    ))
                })?;
                Some(canonical)
            }
            None => None,
        };
        let (manifest, found, directory) = read_manifest(&manifest_path, &sha256)?;
        let (policy, native_artifact_url) = select_bundled_policy_with_probe(
            &manifest,
            TARGET,
            BundledPlatform::current(),
            &directory,
            canonical_native_dir.as_deref(),
            make_native_policy,
        )
        .map_err(plugin_error)?;
        let selected_artifact = SelectedArtifact::from_manifest(
            select(&manifest, &policy, TARGET).map_err(plugin_error)?,
        );
        Ok(Arc::new(Self {
            manifest,
            manifest_sha256: found,
            directory,
            native_dir: canonical_native_dir,
            native_artifact_url,
            supplied: slots,
            policy,
            selected_artifact,
        }))
    }
    pub(crate) const fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    pub(crate) fn manifest_sha256(&self) -> &str {
        &self.manifest_sha256
    }

    pub(crate) fn policy_for_renderer(&self, renderer: RendererMode) -> Policy {
        let mut policy = self.policy.clone();
        if self.policy.force_wasm || renderer == RendererMode::Cpu {
            policy.gpu_policy = GpuPolicy::Off;
            policy.gpu = GpuProbe::unavailable();
        }
        policy
    }

    pub(crate) const fn supplied(&self) -> &BTreeMap<String, PathBuf> {
        &self.supplied
    }

    pub(crate) fn bundled_fetch(&self) -> Bundled {
        Bundled {
            directory: self.directory.clone(),
            native_dir: self.native_dir.clone(),
            native_artifact_url: self.native_artifact_url.clone(),
        }
    }
}

#[uniffi::export]
impl Alpha2 {
    /// Starts `plugin` over `request` on a library thread, where `progress` is called; the
    /// request's `params` go to the plugin.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for an invalid project or request, `PLUGIN_LOAD_FAILED` when
    /// `plugin` is not an extractor; everything later, the `PLUGIN_*` codes included, is the
    /// handle's [`ExtractionHandle::outcome`] result.
    #[uniffi::method(default(progress = None))]
    pub fn extract_plugin(
        self: Arc<Self>,
        request: ExtractRequest,
        plugin: Arc<Plugin>,
        progress: Option<Arc<dyn RunProgress>>,
    ) -> Result<Arc<ExtractionHandle>, Alpha2Error> {
        if plugin.manifest.kind != PluginKind::Extractor {
            return Err(plugin_error(PluginError::new(
                codes::LOAD_FAILED,
                format!(
                    "plugin {} is a processor and cannot be run with extract_plugin",
                    plugin.manifest.id
                ),
            )));
        }
        let run: alpha2_engine::extract::ExtractRequest =
            serde_json::from_str(&request.request_json)
                .map_err(|error| Alpha2Error::invalid(format!("invalid request: {error}")))?;
        let policy = plugin.policy_for_renderer(self.engine_config().renderer);
        self.start_extraction(
            request,
            Box::new(move |cancel| {
                let mut bundled = plugin.bundled_fetch();
                let extractor = load(
                    LoadRequest {
                        manifest: &plugin.manifest,
                        manifest_sha256: &plugin.manifest_sha256,
                        params: &run.params,
                        supplied: &plugin.supplied,
                    },
                    &policy,
                    &mut bundled,
                    cancel,
                )
                .map_err(plugin_error)?;
                Ok(RunExtractor {
                    extractor: Box::new(extractor),
                })
            }),
            progress,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(name: &str) -> alpha2_test_support::ScratchDir {
        alpha2_test_support::scratch_dir(&format!("mobile-{name}"))
    }

    fn corpus_manifest(name: &str) -> serde_json::Value {
        let corpus: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../../tests/cases/plugin-manifest-corpus.json"
        ))
        .expect("corpus");
        corpus
            .iter()
            .find(|case| case["name"] == name)
            .expect("case")["manifest"]
            .clone()
    }

    #[test]
    fn a_manifest_past_its_bound_or_that_is_no_file_is_not_read() {
        let dir = scratch_dir("manifest-bound");
        let refused = |path: &Path, sha256: &str| {
            Plugin::load(
                path.to_string_lossy().into_owned(),
                sha256.to_owned(),
                HashMap::new(),
            )
            .err()
            .expect("refused")
            .to_string()
        };
        let long = dir.join("long.json");
        let mut text = corpus_manifest("complete").to_string();
        text.push_str(&" ".repeat(MAX_MANIFEST_BYTES + 1 - text.len()));
        std::fs::write(&long, &text).expect("manifest");
        let error = refused(&long, &sha256_hex(text.as_bytes()));
        assert!(error.contains("longer than 1048576 bytes"), "{error}");
        let error = refused(&dir, &"0".repeat(64));
        assert!(error.contains("not a regular file"), "{error}");
    }

    #[test]
    fn a_loaded_plugin_gives_its_about_and_output_labels_for_interfaces() {
        let dir = scratch_dir("about");
        let load = |name: &str| {
            let text = corpus_manifest(name).to_string();
            let path = dir.join(format!("{name}.json"));
            std::fs::write(&path, &text).expect("manifest");
            Plugin::load(
                path.to_string_lossy().into_owned(),
                sha256_hex(text.as_bytes()),
                HashMap::new(),
            )
            .expect("loads")
        };
        let labelled = load("about-and-output-labels");
        let plain = load("complete");
        let about: serde_json::Value =
            serde_json::from_str(&labelled.about_json().expect("about")).expect("json");
        assert_eq!(about["name"], "Silence");
        let descriptor: serde_json::Value =
            serde_json::from_str(&labelled.descriptor_json()).expect("json");
        assert_eq!(descriptor["outputs"][0]["label"], "Silences");
        assert_eq!(plain.about_json(), None);
    }

    #[test]
    fn a_native_plugin_is_refused_on_mobile() {
        let mut manifest = corpus_manifest("complete");
        manifest["artifacts"]
            .as_array_mut()
            .expect("artifacts")
            .retain(|artifact| artifact["type"] != "wasm");
        let text = manifest.to_string();
        let path =
            std::env::temp_dir().join(format!("alpha2-mobile-native-{}.json", std::process::id()));
        std::fs::write(&path, &text).expect("manifest");
        let refused = Plugin::load(
            path.to_string_lossy().into_owned(),
            sha256_hex(text.as_bytes()),
            HashMap::new(),
        )
        .err()
        .expect("refused");
        let _ = std::fs::remove_file(&path);
        assert_eq!(refused.code(), codes::NATIVE_REFUSED);
        assert!(
            refused.to_string().contains("runs plugins only as wasm"),
            "{refused}"
        );
    }

    #[test]
    fn a_relative_supplied_path_is_refused() {
        let refused = Plugin::load(
            "/nowhere/manifest.json".to_owned(),
            String::new(),
            HashMap::from([("model".to_owned(), "models/a.bin".to_owned())]),
        )
        .err()
        .expect("refused");
        assert_eq!(refused.code(), "INVALID_REQUEST");
        assert_eq!(
            refused.to_string(),
            "supplied.model is not an absolute path: models/a.bin"
        );
    }

    #[test]
    fn load_bundled_refuses_relative_native_dir_and_missing_native_dir() {
        let refused = Plugin::load_bundled(
            "/nowhere/manifest.json".to_owned(),
            String::new(),
            Some("jniLibs/arm64-v8a".to_owned()),
            HashMap::new(),
        )
        .err()
        .expect("relative native_dir refused");
        assert_eq!(refused.code(), "INVALID_REQUEST");
        assert!(refused.to_string().contains("native_dir"), "{refused}");

        let missing = std::env::temp_dir().join(format!(
            "alpha2-mobile-missing-native-dir-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&missing);
        let refused = Plugin::load_bundled(
            "/nowhere/manifest.json".to_owned(),
            String::new(),
            Some(missing.to_string_lossy().into_owned()),
            HashMap::new(),
        )
        .err()
        .expect("missing native_dir refused");
        assert_eq!(refused.code(), codes::FETCH_FAILED);
    }

    #[test]
    fn a_bundled_plugin_reads_only_paths_under_its_manifest() {
        let dir = scratch_dir("bundled");
        let outside = scratch_dir("outside");
        std::fs::create_dir_all(dir.join("x86_64")).expect("dir");
        let inside_file = dir.join("x86_64/a.so");
        std::fs::write(&inside_file, b"ok").expect("file");
        let secret = outside.join("secret.bin");
        std::fs::write(&secret, b"secret").expect("secret");
        let canonical_dir = std::fs::canonicalize(&dir).expect("canonical dir");
        let canonical_file = std::fs::canonicalize(&inside_file).expect("canonical file");
        let mut bundled = Bundled::manifest_only(canonical_dir);
        assert_eq!(
            bundled.fetch("x86_64/a.so", "", 0),
            Ok(Fetched {
                path: canonical_file,
            })
        );
        for refused in [
            "../x",
            "a/../../x",
            "a?/../../secret",
            "a#../../secret",
            "/etc/hostname",
            "file:///etc/hostname",
            "https://example.com/a.wasm",
        ] {
            assert_eq!(
                bundled.fetch(refused, "", 0).expect_err(refused).code,
                codes::FETCH_FAILED
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, dir.join("escape.bin")).expect("symlink");
            assert_eq!(
                bundled
                    .fetch("escape.bin", "", 0)
                    .expect_err("symlink escape")
                    .code,
                codes::FETCH_FAILED
            );
        }
    }

    #[test]
    fn bundled_native_dir_resolves_flat_jni_libs_and_blocks_escapes_and_https() {
        let manifest_dir = scratch_dir("native-manifest");
        let native_dir = scratch_dir("native-libs");
        let outside = scratch_dir("native-outside");
        let resource = manifest_dir.join("model.bin");
        std::fs::write(&resource, b"weights").expect("resource");
        let flat_so = native_dir.join("libalpha2_plugin_demo.so");
        std::fs::write(&flat_so, b"elf").expect("so");
        let secret = outside.join("secret.so");
        std::fs::write(&secret, b"secret").expect("secret");

        let mut bundled = Bundled {
            directory: std::fs::canonicalize(&manifest_dir).expect("manifest dir"),
            native_dir: Some(std::fs::canonicalize(&native_dir).expect("native dir")),
            native_artifact_url: Some("aarch64-linux-android/libalpha2_plugin_demo.so".to_owned()),
        };
        assert_eq!(
            bundled.fetch("aarch64-linux-android/libalpha2_plugin_demo.so", "", 0),
            Ok(Fetched {
                path: std::fs::canonicalize(&flat_so).expect("flat so"),
            })
        );
        assert_eq!(
            bundled.fetch("model.bin", "", 0),
            Ok(Fetched {
                path: std::fs::canonicalize(&resource).expect("resource"),
            })
        );
        assert_eq!(
            bundled
                .fetch("https://example.com/libalpha2_plugin_demo.so", "", 0)
                .expect_err("https refused")
                .code,
            codes::FETCH_FAILED
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, native_dir.join("libescape.so")).expect("symlink");
            let mut escape = Bundled {
                directory: std::fs::canonicalize(&manifest_dir).expect("manifest dir"),
                native_dir: Some(std::fs::canonicalize(&native_dir).expect("native dir")),
                native_artifact_url: Some("aarch64-linux-android/libescape.so".to_owned()),
            };
            assert_eq!(
                escape
                    .fetch("aarch64-linux-android/libescape.so", "", 0)
                    .expect_err("symlink escape")
                    .code,
                codes::FETCH_FAILED
            );
        }
    }

    fn stub_table() -> PluginV1 {
        unsafe extern "C" fn stub_describe(_: *mut usize) -> *const u8 {
            std::ptr::null()
        }
        unsafe extern "C" fn stub_create(
            _: *const alpha2_host_plugins::HostV1,
        ) -> *mut std::ffi::c_void {
            std::ptr::null_mut()
        }
        unsafe extern "C" fn stub_destroy(_: *mut std::ffi::c_void) {}
        unsafe extern "C" fn stub_begin(_: *mut std::ffi::c_void, _: *const u8, _: usize) -> i32 {
            0
        }
        unsafe extern "C" fn stub_pass(_: *mut std::ffi::c_void, _: u32, _: u32) -> i32 {
            0
        }
        unsafe extern "C" fn stub_video(
            _: *mut std::ffi::c_void,
            _: i64,
            _: u32,
            _: u32,
            _: u32,
            _: *const u8,
            _: usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn stub_audio(
            _: *mut std::ffi::c_void,
            _: i64,
            _: i64,
            _: u32,
            _: u32,
            _: u32,
            _: *const f32,
            _: usize,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn stub_end(_: *mut std::ffi::c_void) -> i32 {
            0
        }
        PluginV1 {
            abi: 1,
            size: u32::try_from(size_of::<PluginV1>()).expect("size"),
            describe: stub_describe,
            create: stub_create,
            destroy: stub_destroy,
            begin: stub_begin,
            pass: stub_pass,
            video: stub_video,
            audio: stub_audio,
            end: stub_end,
        }
    }

    #[test]
    fn android_bundled_policy_selection_and_wasm_fallback() {
        const ANDROID: &str = "aarch64-linux-android";
        let manifest_dir = scratch_dir("policy-android-manifest");
        let native_dir = scratch_dir("policy-android-native");

        let mut base = corpus_manifest("complete");
        base["id"] = serde_json::json!("alpha2.test.mobile.android");
        base["descriptor"]["id"] = serde_json::json!("alpha2.test.mobile.android");
        let wasm_entry = base["artifacts"]
            .as_array()
            .expect("artifacts")
            .iter()
            .find(|artifact| artifact["type"] == "wasm")
            .expect("wasm")
            .clone();
        let android_cdylib = serde_json::json!({
            "target": ANDROID,
            "type": "cdylib",
            "url": format!("{ANDROID}/libalpha2_plugin_demo.so"),
            "sha256": sha256_hex(b"elf"),
            "bytes": 3,
        });

        let mut android_both = base;
        android_both["artifacts"] = serde_json::json!([wasm_entry, android_cdylib]);
        let android_both = parse_manifest(&android_both.to_string()).expect("manifest");

        let (policy, native_url) = select_bundled_policy(
            &android_both,
            ANDROID,
            BundledPlatform::Android,
            &manifest_dir,
            Some(&native_dir),
        )
        .expect("missing so falls back to wasm");
        assert!(policy.force_wasm);
        assert!(!policy.allow_native);
        assert_eq!(native_url, None);

        std::fs::write(native_dir.join("libalpha2_plugin_demo.so"), b"elf").expect("so");
        let (policy, native_url) = select_bundled_policy(
            &android_both,
            ANDROID,
            BundledPlatform::Android,
            &manifest_dir,
            Some(&native_dir),
        )
        .expect("present so selects native");
        assert!(policy.allow_native);
        assert!(!policy.force_wasm);
        assert_eq!(policy.isolation, Isolation::InProcess);
        assert_eq!(
            native_url.as_deref(),
            Some("aarch64-linux-android/libalpha2_plugin_demo.so")
        );
    }

    #[test]
    fn ios_bundled_policy_selection_and_wasm_fallback() {
        const IOS: &str = "aarch64-apple-ios";
        let manifest_dir = scratch_dir("policy-ios-manifest");

        let mut base = corpus_manifest("complete");
        base["id"] = serde_json::json!("alpha2.test.mobile.ios");
        base["descriptor"]["id"] = serde_json::json!("alpha2.test.mobile.ios");
        let wasm_entry = base["artifacts"]
            .as_array()
            .expect("artifacts")
            .iter()
            .find(|artifact| artifact["type"] == "wasm")
            .expect("wasm")
            .clone();
        let ios_staticlib = serde_json::json!({
            "target": IOS,
            "type": "staticlib",
            "url": format!("{IOS}/libalpha2_plugin_demo.a"),
            "sha256": sha256_hex(b""),
            "bytes": 0,
        });

        let mut ios_both = base.clone();
        ios_both["artifacts"] = serde_json::json!([wasm_entry, ios_staticlib.clone()]);
        let ios_both = parse_manifest(&ios_both.to_string()).expect("manifest");

        let (policy, _) =
            select_bundled_policy(&ios_both, IOS, BundledPlatform::Ios, &manifest_dir, None)
                .expect("unregistered staticlib falls back to wasm");
        assert!(policy.force_wasm);
        assert!(!policy.allow_native);

        let mut ios_only = base.clone();
        ios_only["artifacts"] = serde_json::json!([ios_staticlib]);
        let ios_only = parse_manifest(&ios_only.to_string()).expect("manifest");
        assert_eq!(
            select_bundled_policy(&ios_only, IOS, BundledPlatform::Ios, &manifest_dir, None)
                .expect_err("unregistered staticlib without wasm")
                .code,
            codes::NO_ARTIFACT
        );

        let mut ios_cdylib_only = base;
        ios_cdylib_only["artifacts"] = serde_json::json!([{
            "target": IOS,
            "type": "cdylib",
            "url": format!("{IOS}/libalpha2_plugin_demo.dylib"),
            "sha256": sha256_hex(b"dylib"),
            "bytes": 5,
        }]);
        let ios_cdylib_only = parse_manifest(&ios_cdylib_only.to_string()).expect("manifest");
        assert_eq!(
            select_bundled_policy(
                &ios_cdylib_only,
                IOS,
                BundledPlatform::Ios,
                &manifest_dir,
                None,
            )
            .expect_err("cdylib refused on iOS")
            .code,
            codes::NATIVE_REFUSED
        );

        StaticPluginRegistry::global().register("alpha2.test.mobile.ios", IOS, stub_table());
        let (policy, native_url) =
            select_bundled_policy(&ios_both, IOS, BundledPlatform::Ios, &manifest_dir, None)
                .expect("registered staticlib selects native");
        let _ = StaticPluginRegistry::global().unregister("alpha2.test.mobile.ios", IOS);
        assert!(policy.allow_native);
        assert!(!policy.force_wasm);
        assert_eq!(policy.gpu_policy, GpuPolicy::Off);
        assert_eq!(policy.gpu.get(), GpuEnvironment::unavailable());
        assert_eq!(native_url, None);
    }

    #[test]
    fn extractor_and_processor_manifests_load_and_refuse_kind_mismatch() {
        let dir = scratch_dir("kind-mismatch");
        let extractor_text = corpus_manifest("complete").to_string();
        let extractor_path = dir.join("extractor.json");
        std::fs::write(&extractor_path, &extractor_text).expect("extractor manifest");

        let processor_manifest = serde_json::json!({
            "abi": "alpha2-plugin/1",
            "id": "alpha2.test.mobile.processor",
            "version": "1.0.0",
            "kind": "processor",
            "descriptor": {
                "id": "alpha2.test.mobile.processor",
                "version": 1,
                "input": {
                    "media": "audio",
                    "from": ["timeline"],
                    "format": "f32",
                    "sample_rate": 48_000,
                    "channels": "source"
                },
                "outputs": [{
                    "name": "audio",
                    "kind": "audio",
                    "format": "f32",
                    "sample_rate": 48_000,
                    "channels": "source"
                }]
            },
            "artifacts": [{
                "target": WASM_TARGET,
                "type": "wasm",
                "url": "plugin.wasm",
                "sha256": sha256_hex(b"wasm"),
                "bytes": 4
            }],
            "resources": []
        });
        let processor_text = processor_manifest.to_string();
        let processor_path = dir.join("processor.json");
        std::fs::write(&processor_path, &processor_text).expect("processor manifest");

        let extractor = Plugin::load(
            extractor_path.to_string_lossy().into_owned(),
            sha256_hex(extractor_text.as_bytes()),
            HashMap::new(),
        )
        .expect("extractor loads");
        assert_eq!(extractor.kind(), "extractor");

        let processor = Plugin::load(
            processor_path.to_string_lossy().into_owned(),
            sha256_hex(processor_text.as_bytes()),
            HashMap::new(),
        )
        .expect("processor loads");
        assert_eq!(processor.kind(), "processor");

        let bundled_processor = Plugin::load_bundled(
            processor_path.to_string_lossy().into_owned(),
            sha256_hex(processor_text.as_bytes()),
            None,
            HashMap::new(),
        )
        .expect("bundled processor loads");
        assert_eq!(bundled_processor.kind(), "processor");

        let engine = Alpha2::new(crate::EngineConfig::default());
        let extract_err = Arc::clone(&engine)
            .extract_plugin(ExtractRequest::default(), processor, None)
            .err()
            .expect("processor refused by extract_plugin");
        assert_eq!(extract_err.code(), codes::LOAD_FAILED);

        let process_err = engine
            .process_plugin(crate::ProcessRequest::default(), extractor, None)
            .err()
            .expect("extractor refused by process_plugin");
        assert_eq!(process_err.code(), codes::LOAD_FAILED);
    }

    #[test]
    fn wasm_load_disables_gpu_for_every_renderer_mode() {
        let dir = scratch_dir("gpu-wasm");
        let text = corpus_manifest("complete").to_string();
        let path = dir.join("wasm.json");
        std::fs::write(&path, &text).expect("manifest");

        let plugin = Plugin::load(
            path.to_string_lossy().into_owned(),
            sha256_hex(text.as_bytes()),
            HashMap::new(),
        )
        .expect("wasm plugin loads");

        assert!(plugin.policy.force_wasm);
        assert!(!plugin.policy.gpu.get().allowed);
        assert_eq!(plugin.policy.gpu.get(), GpuEnvironment::unavailable());
        assert_eq!(plugin.policy.gpu_policy, GpuPolicy::Off);

        for renderer in [RendererMode::Auto, RendererMode::Gpu, RendererMode::Cpu] {
            let effective = plugin.policy_for_renderer(renderer);
            assert!(!effective.gpu.get().allowed);
            assert_eq!(effective.gpu.get(), GpuEnvironment::unavailable());
            assert_eq!(effective.gpu_policy, GpuPolicy::Off);
        }
    }

    #[test]
    fn bundled_native_policy_uses_probed_gpu_and_respects_cpu_renderer() {
        const ID: &str = "alpha2.test.mobile.gpu.bundled";
        let dir = scratch_dir("gpu-bundled");

        let mut manifest = corpus_manifest("complete");
        manifest["id"] = serde_json::json!(ID);
        manifest["descriptor"]["id"] = serde_json::json!(ID);
        let wasm_entry = manifest["artifacts"]
            .as_array()
            .expect("artifacts")
            .iter()
            .find(|artifact| artifact["type"] == "wasm")
            .expect("wasm")
            .clone();
        let staticlib_entry = serde_json::json!({
            "target": TARGET,
            "type": "staticlib",
            "url": format!("{TARGET}/libalpha2_plugin_gpu_test.a"),
            "sha256": sha256_hex(b""),
            "bytes": 0,
        });
        manifest["artifacts"] = serde_json::json!([wasm_entry, staticlib_entry]);

        let text = manifest.to_string();
        let path = dir.join("bundled.json");
        std::fs::write(&path, &text).expect("manifest");
        let hash = sha256_hex(text.as_bytes());

        let fallback = Plugin::load_bundled(
            path.to_string_lossy().into_owned(),
            hash.clone(),
            None,
            HashMap::new(),
        )
        .expect("unregistered staticlib falls back to wasm");
        assert_eq!(
            fallback.selected_artifact(),
            SelectedArtifact {
                target: WASM_TARGET.to_owned(),
                kind: "wasm".to_owned(),
            }
        );
        assert!(fallback.policy.force_wasm);
        assert!(!fallback.policy.gpu.get().allowed);
        assert_eq!(fallback.policy.gpu_policy, GpuPolicy::Off);
        assert!(
            !fallback
                .policy_for_renderer(RendererMode::Gpu)
                .gpu
                .get()
                .allowed
        );

        StaticPluginRegistry::global().register(ID, TARGET, stub_table());
        let bundled = Plugin::load_bundled(
            path.to_string_lossy().into_owned(),
            hash,
            None,
            HashMap::new(),
        );
        let _ = StaticPluginRegistry::global().unregister(ID, TARGET);

        let bundled = bundled.expect("registered staticlib selects native");
        assert_eq!(
            bundled.selected_artifact(),
            SelectedArtifact {
                target: TARGET.to_owned(),
                kind: "staticlib".to_owned(),
            }
        );
        let expected_gpu = probed_gpu();
        assert!(bundled.policy.allow_native);
        assert!(!bundled.policy.force_wasm);
        assert_eq!(bundled.policy.gpu_policy, GpuPolicy::Auto);
        assert_eq!(bundled.policy.gpu.get(), expected_gpu);

        for renderer in [RendererMode::Auto, RendererMode::Gpu] {
            let effective = bundled.policy_for_renderer(renderer);
            assert_eq!(effective.gpu_policy, GpuPolicy::Auto);
            assert_eq!(effective.gpu.get(), expected_gpu);
        }

        let cpu = bundled.policy_for_renderer(RendererMode::Cpu);
        assert_eq!(cpu.gpu_policy, GpuPolicy::Off);
        assert!(!cpu.gpu.get().allowed);
        assert_eq!(cpu.gpu.get(), GpuEnvironment::unavailable());
    }

    #[test]
    fn load_bundled_defers_gpu_probe_until_a_gpu_capable_run_evaluates_it() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        const ID: &str = "alpha2.test.mobile.gpu.lazy";
        let dir = scratch_dir("gpu-lazy");

        let mut manifest = corpus_manifest("complete");
        manifest["id"] = serde_json::json!(ID);
        manifest["descriptor"]["id"] = serde_json::json!(ID);
        let staticlib_entry = serde_json::json!({
            "target": TARGET,
            "type": "staticlib",
            "url": format!("{TARGET}/libalpha2_plugin_lazy.a"),
            "sha256": sha256_hex(b""),
            "bytes": 0,
        });
        manifest["artifacts"] = serde_json::json!([staticlib_entry]);

        let text = manifest.to_string();
        let path = dir.join("lazy.json");
        std::fs::write(&path, &text).expect("manifest");
        let hash = sha256_hex(text.as_bytes());

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        StaticPluginRegistry::global().register(ID, TARGET, stub_table());
        let bundled = Plugin::load_bundled_with_probe(
            path.to_string_lossy().into_owned(),
            hash,
            None,
            HashMap::new(),
            move || {
                native_policy_with_probe(GpuProbe::lazy(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                    GpuEnvironment::unavailable()
                }))
            },
        );
        let _ = StaticPluginRegistry::global().unregister(ID, TARGET);

        let bundled = bundled.expect("registered staticlib loads");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            bundled.selected_artifact(),
            SelectedArtifact {
                target: TARGET.to_owned(),
                kind: "staticlib".to_owned(),
            }
        );

        let cpu_policy = bundled.policy_for_renderer(RendererMode::Cpu);
        let _ = cpu_policy.gpu.hints(cpu_policy.gpu_policy);
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let auto_policy = bundled.policy_for_renderer(RendererMode::Auto);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let _ = auto_policy.gpu.hints(auto_policy.gpu_policy);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let _ = auto_policy.gpu.hints(auto_policy.gpu_policy);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
