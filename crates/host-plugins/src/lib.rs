//! Loads extractor plugins. The trust policy picks a manifest's artifact, which is checked against
//! its hash and loaded as an [`Extractor`] the session drives like any other. wasm modules run in
//! wasmtime, sandboxed, with capped memory and bounded calls. Native libraries run only for
//! plugins the caller allows, in this process or in a worker process of their own
//! ([`Isolation`]).
//!
//! The caller fetches: [`load`] asks a [`Fetch`] for each file by URL and hash.

mod compile;
mod module_cache;
mod native;
mod partial_file;
mod process;
#[cfg(test)]
mod process_tests;
mod resources;
#[cfg(test)]
mod resources_tests;
#[cfg(test)]
mod tests;
mod verified;
mod wasm;
#[cfg(feature = "wire-fuzz")]
pub mod wire;
#[cfg(not(feature = "wire-fuzz"))]
mod wire;
pub mod worker;

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use alpha2_engine::extract::{
    ArtifactKind, AudioInput, Descriptor, Emitter, Extractor, ExtractorError, ManifestError,
    OutputCap, OutputKind, OutputSpec, PassInfo, PluginArtifact, PluginKind, PluginManifest,
    RunContext, VideoFormat, VideoInput, WASM_TARGET, params_problem, resolve_lazy_resources,
};
use alpha2_engine::process::{ProcessEmitter, Processor};
use alpha2_media::{CancelToken, shown_url};
use alpha2_model::{
    DataInterval, DataWord, MAX_DATA_CHANNELS, MAX_DATA_LABEL_BYTES, MadeByPlugin, SuppliedFile,
};
use alpha2_plugin_abi::records::{
    AUDIO_BLOCK, DEFAULT_MAX_AUDIO_CHANNELS, DEFAULT_MAX_AUDIO_FRAMES, DEFAULT_MAX_MASK_PIXELS,
    INTERVAL, Limits, MASK_FRAME, Record, SAMPLE, WORD, decode_body, mask_format, split_record,
};
use alpha2_plugin_abi::{direction, status, video_format};
use alpha2_time::MediaTime;
use sha2::{Digest, Sha256};

pub use alpha2_engine::extract::{AdapterClass, GpuBackend, GpuHints, GpuPreference};
pub use alpha2_plugin_abi::{HostV1, PluginV1};
pub use module_cache::finish_storing_modules;
pub use native::StaticPluginRegistry;
pub use partial_file::{PartialFile, own_name};
pub use process::{DEFAULT_IDLE_TTL, DEFAULT_MAX_IDLE_WORKERS, WorkerPool};
pub use verified::{HashStamp, VerifiedFiles};

/// Registers a statically linked native plugin table for [`TARGET`] in the global registry.
pub fn register_static_plugin(id: impl Into<String>, table: PluginV1) {
    StaticPluginRegistry::global().register_current_target(id, table);
}

/// One entry returned by the statically linked plugin hook: `(plugin_id, table_fn)`.
#[cfg(feature = "linked-plugins")]
pub type LinkedPluginEntry = (&'static str, fn() -> &'static PluginV1);

#[cfg(feature = "linked-plugins")]
#[expect(
    unsafe_code,
    reason = "declares the external hook defined by a linked bundle crate"
)]
unsafe extern "Rust" {
    safe fn _alpha2_linked_plugins() -> &'static [LinkedPluginEntry];
}

#[cfg(all(feature = "linked-plugins", feature = "linked-plugins-empty"))]
#[expect(
    unsafe_code,
    reason = "provides an empty linked-plugins hook when all workspace features are enabled"
)]
#[unsafe(export_name = "_alpha2_linked_plugins")]
extern "Rust" fn empty_linked_plugins() -> &'static [LinkedPluginEntry] {
    &[]
}

#[cfg(feature = "linked-plugins")]
pub(crate) fn linked_plugins() -> &'static [LinkedPluginEntry] {
    _alpha2_linked_plugins()
}

/// The error codes plugins fail with, the same on every surface.
pub mod codes {
    /// A manifest, artifact or resource could not be fetched.
    pub const FETCH_FAILED: &str = "PLUGIN_FETCH_FAILED";
    /// A file's SHA-256 or length differs from what the manifest pins.
    pub const HASH_MISMATCH: &str = "PLUGIN_HASH_MISMATCH";
    /// The plugin implements an ABI this build does not.
    pub const ABI_UNSUPPORTED: &str = "PLUGIN_ABI_UNSUPPORTED";
    /// No artifact runs here; the message lists the targets the manifest offers.
    pub const NO_ARTIFACT: &str = "PLUGIN_NO_ARTIFACT";
    /// Only a native artifact runs here, and the caller did not allow native code.
    pub const NATIVE_REFUSED: &str = "PLUGIN_NATIVE_REFUSED";
    /// The host's plugin policy refuses the plugin or one of its files.
    pub const REFUSED: &str = "PLUGIN_REFUSED";
    /// The artifact's descriptor differs from the manifest's.
    pub const DESCRIPTOR_MISMATCH: &str = "PLUGIN_DESCRIPTOR_MISMATCH";
    /// The wasm module uses a feature outside [`alpha2_engine::extract::allowed_wasm_features`],
    /// or imports something else.
    pub const UNSUPPORTED_FEATURE: &str = "PLUGIN_UNSUPPORTED_FEATURE";
    /// The manifest is not one, or the artifact did not load.
    pub const LOAD_FAILED: &str = "PLUGIN_LOAD_FAILED";
    /// A wasm trap, or a native panic caught at the boundary.
    pub const TRAPPED: &str = "PLUGIN_TRAPPED";
    /// The wasm module ran past its memory cap or table bound, or a call past its deadline.
    pub const LIMIT: &str = "PLUGIN_LIMIT";
    /// A file the caller supplied for a resource slot does not fit the slot; `details` names the
    /// slot and the reason.
    pub const RESOURCE_INVALID: &str = "PLUGIN_RESOURCE_INVALID";
}

/// The code of a load or call that stopped because the caller's cancel token was set. It is not a
/// plugin code: the request ends as cancelled.
pub const CANCELLED: &str = "CANCELLED";

/// The code of a load whose params break the descriptor's `params_schema`. It is not a plugin code:
/// the caller's request is wrong.
pub const INVALID_INPUT: &str = "INVALID_INPUT";

/// Every plugin error code.
pub const PLUGIN_CODES: [&str; 12] = [
    codes::FETCH_FAILED,
    codes::HASH_MISMATCH,
    codes::ABI_UNSUPPORTED,
    codes::NO_ARTIFACT,
    codes::NATIVE_REFUSED,
    codes::REFUSED,
    codes::DESCRIPTOR_MISMATCH,
    codes::UNSUPPORTED_FEATURE,
    codes::LOAD_FAILED,
    codes::TRAPPED,
    codes::LIMIT,
    codes::RESOURCE_INVALID,
];

/// Why a plugin did not load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginError {
    /// One of [`codes`], [`CANCELLED`] or [`INVALID_INPUT`].
    pub code: &'static str,
    /// What went wrong.
    pub message: String,
    /// What a caller reads besides the code: `slot` and `reason` for
    /// [`codes::RESOURCE_INVALID`], `exit`, `signal` or `wire` for an isolated child that failed.
    pub details: Option<serde_json::Map<String, serde_json::Value>>,
}

impl PluginError {
    /// An error with `code`.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    /// The error with `details`.
    #[must_use]
    pub fn with_details(mut self, details: serde_json::Map<String, serde_json::Value>) -> Self {
        self.details = Some(details);
        self
    }

    /// A [`codes::RESOURCE_INVALID`] error for `slot`, for one of [`slot_reasons`].
    pub fn resource_invalid(slot: &str, reason: &str, message: impl Into<String>) -> Self {
        let mut details = serde_json::Map::new();
        details.insert("slot".to_owned(), slot.into());
        details.insert("reason".to_owned(), reason.into());
        Self::new(codes::RESOURCE_INVALID, message).with_details(details)
    }

    /// The error as a call's failure.
    #[must_use]
    pub fn into_call_error(self) -> ExtractorError {
        let error = ExtractorError::with_code(self.code, self.message);
        match self.details {
            Some(details) => error.with_details(details),
            None => error,
        }
    }
}

/// The `reason` of a [`codes::RESOURCE_INVALID`] error.
pub mod slot_reasons {
    /// A required slot was not filled.
    pub const MISSING: &str = "missing";
    /// The caller filled a slot the manifest does not declare.
    pub const UNKNOWN_SLOT: &str = "unknown_slot";
    /// A file where the slot takes a directory, or the other way round.
    pub const SHAPE: &str = "shape";
    /// A file longer than the slot's `max_bytes`, or than a wasm module can read.
    pub const TOO_LARGE: &str = "too_large";
    /// A directory with more files than a slot holds.
    pub const TOO_MANY_FILES: &str = "too_many_files";
    /// A directory deeper than a slot holds, or one that is its own ancestor.
    pub const TOO_DEEP: &str = "too_deep";
    /// A file whose resource name is longer than a slot's names may be.
    pub const NAME_TOO_LONG: &str = "name_too_long";
    /// A file whose name is not UTF-8.
    pub const NOT_UTF8: &str = "not_utf8";
}

impl fmt::Display for PluginError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for PluginError {}

impl From<ManifestError> for PluginError {
    fn from(error: ManifestError) -> Self {
        let code = match error {
            ManifestError::UnsupportedAbi(_) => codes::ABI_UNSUPPORTED,
            _ => codes::LOAD_FAILED,
        };
        Self::new(code, error.to_string())
    }
}

/// Reads and checks a manifest.
///
/// # Errors
/// `PLUGIN_ABI_UNSUPPORTED` for another ABI, `PLUGIN_LOAD_FAILED` for a manifest that is not one.
pub fn parse_manifest(text: &str) -> Result<PluginManifest, PluginError> {
    PluginManifest::from_json(text).map_err(PluginError::from)
}

/// Host-level policy governing native plugin GPU access.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GpuPolicy {
    /// Allow hardware GPUs and let each plugin choose based on workload and adapter class.
    #[default]
    Auto,
    /// Deny GPU access to all plugins.
    Off,
    /// Prefer GPU execution whenever a hardware GPU is available.
    Force,
}

/// Probed host GPU capability summary cached once per host process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct GpuEnvironment {
    /// Whether a non-software hardware GPU is available on this host.
    pub allowed: bool,
    /// Hardware class of the detected adapter.
    pub adapter_class: AdapterClass,
    /// Primary graphics API detected on the host.
    pub backend: GpuBackend,
}

impl GpuEnvironment {
    /// An environment with no eligible hardware GPU.
    #[must_use]
    pub const fn unavailable() -> Self {
        Self {
            allowed: false,
            adapter_class: AdapterClass::None,
            backend: GpuBackend::None,
        }
    }

    /// Constructs a host GPU summary from probed capability fields.
    #[must_use]
    pub const fn from_parts(
        allowed: bool,
        adapter_class: AdapterClass,
        backend: GpuBackend,
    ) -> Self {
        if allowed {
            Self {
                allowed: true,
                adapter_class,
                backend,
            }
        } else {
            Self::unavailable()
        }
    }

    /// Resolves the [`GpuHints`] delivered to a native plugin under `policy`.
    #[must_use]
    pub const fn hints(self, policy: GpuPolicy) -> GpuHints {
        match policy {
            GpuPolicy::Off => GpuHints::disabled(),
            GpuPolicy::Auto => GpuHints {
                allowed: self.allowed,
                preference: if self.allowed {
                    GpuPreference::Auto
                } else {
                    GpuPreference::Cpu
                },
                adapter_class: self.adapter_class,
                backend: self.backend,
            },
            GpuPolicy::Force => GpuHints {
                allowed: self.allowed,
                preference: if self.allowed {
                    GpuPreference::Gpu
                } else {
                    GpuPreference::Cpu
                },
                adapter_class: self.adapter_class,
                backend: self.backend,
            },
        }
    }
}

/// Cloneable lazy source of [`GpuEnvironment`], evaluated at most once when a native plugin may
/// use a hardware GPU.
#[derive(Clone)]
pub struct GpuProbe(Arc<GpuProbeInner>);

enum GpuProbeInner {
    Fixed(GpuEnvironment),
    Lazy {
        value: OnceLock<GpuEnvironment>,
        probe: Box<dyn Fn() -> GpuEnvironment + Send + Sync>,
    },
}

impl GpuProbe {
    /// A source reporting no eligible hardware GPU without probing.
    #[must_use]
    pub fn unavailable() -> Self {
        Self::fixed(GpuEnvironment::unavailable())
    }

    /// A source backed by a precomputed [`GpuEnvironment`].
    #[must_use]
    pub fn fixed(environment: GpuEnvironment) -> Self {
        Self(Arc::new(GpuProbeInner::Fixed(environment)))
    }

    /// A lazy source that runs `probe` at most once on first evaluation and caches the result.
    #[must_use]
    pub fn lazy(probe: impl Fn() -> GpuEnvironment + Send + Sync + 'static) -> Self {
        Self(Arc::new(GpuProbeInner::Lazy {
            value: OnceLock::new(),
            probe: Box::new(probe),
        }))
    }

    /// Evaluates the probe if needed and returns the cached [`GpuEnvironment`].
    #[must_use]
    pub fn get(&self) -> GpuEnvironment {
        match &*self.0 {
            GpuProbeInner::Fixed(environment) => *environment,
            GpuProbeInner::Lazy { value, probe } => *value.get_or_init(probe),
        }
    }

    /// Resolves the [`GpuHints`] delivered to a native plugin under `policy`, without evaluating
    /// the probe when `policy` is [`GpuPolicy::Off`].
    #[must_use]
    pub fn hints(&self, policy: GpuPolicy) -> GpuHints {
        match policy {
            GpuPolicy::Off => GpuHints::disabled(),
            GpuPolicy::Auto | GpuPolicy::Force => self.get().hints(policy),
        }
    }
}

impl Default for GpuProbe {
    fn default() -> Self {
        Self::unavailable()
    }
}

impl From<GpuEnvironment> for GpuProbe {
    fn from(environment: GpuEnvironment) -> Self {
        Self::fixed(environment)
    }
}

impl PartialEq for GpuProbe {
    fn eq(&self, other: &Self) -> bool {
        match (&*self.0, &*other.0) {
            (GpuProbeInner::Fixed(left), GpuProbeInner::Fixed(right)) => left == right,
            _ => Arc::ptr_eq(&self.0, &other.0),
        }
    }
}

impl Eq for GpuProbe {}

impl fmt::Debug for GpuProbe {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &*self.0 {
            GpuProbeInner::Fixed(environment) => formatter
                .debug_tuple("GpuProbe::Fixed")
                .field(environment)
                .finish(),
            GpuProbeInner::Lazy { value, .. } => formatter
                .debug_struct("GpuProbe::Lazy")
                .field("probed", &value.get())
                .finish(),
        }
    }
}

/// What the caller allows a plugin. A program that calls [`load`] is its own operator: it decides
/// here what the `alpha2-host` operator decides with its `serve` flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    /// Native code runs with the process's rights; refused unless allowed.
    pub allow_native: bool,
    /// The wasm artifact even where a native one is allowed.
    pub force_wasm: bool,
    /// The most linear memory a wasm module may have, in bytes; at most [`MAX_MEMORY_BYTES`].
    pub memory_bytes: u64,
    /// The longest one wasm call may run.
    pub call_deadline: Duration,
    /// Where files the caller supplies for resource slots may lie.
    pub resource_root: ResourceRoot,
    /// Where a native artifact runs.
    pub isolation: Isolation,
    /// Host-level policy governing native plugin GPU access.
    pub gpu_policy: GpuPolicy,
    /// Lazy source of host GPU capabilities, evaluated only when a native plugin may use a GPU.
    pub gpu: GpuProbe,
    /// Whether isolated native workers may be reused across runs via [`Self::worker_pool`].
    pub warm_workers: bool,
    /// Shared pool of idle native plugin workers when [`Self::warm_workers`] is enabled.
    pub worker_pool: Option<WorkerPool>,
    /// Where compiled wasm modules are kept between processes, in a directory made private. They
    /// are machine code this process runs, so nobody the caller does not trust may write there.
    pub module_cache: Option<PathBuf>,
    /// Bounds of a wasm module's compile in a worker ([`Isolation::Child`]).
    pub compile: CompileLimits,
}

/// What compiling one wasm module in a worker process may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompileLimits {
    /// The most memory of the worker, in bytes.
    pub memory_bytes: u64,
    /// The longest the worker may run.
    pub deadline: Duration,
}

impl Default for CompileLimits {
    /// [`alpha2_host_worker::default_memory_limit`] and five minutes.
    fn default() -> Self {
        Self {
            memory_bytes: alpha2_host_worker::default_memory_limit(),
            deadline: Duration::from_mins(5),
        }
    }
}

/// Where a native artifact runs and a wasm module is compiled; wasm modules always run in this
/// process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Isolation {
    /// In this process: a crash of the plugin ends it, and a call runs to its end. A module compile
    /// has no limits, and goes on without the load that started it.
    #[default]
    InProcess,
    /// In a worker process per run, started with this command: a crash or a hang fails the run,
    /// and cancel and the call deadline kill the worker. A program that writes to a dead worker's
    /// pipe needs `SIGPIPE` ignored, as Rust programs have it. A wasm module that is not in the
    /// module cache is compiled in such a worker too, within [`Policy::compile`].
    Child(WorkerCommand),
}

/// The command that runs [`worker::main`], whose standard input and output become the pipes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WorkerCommand {
    /// The program, usually this one.
    pub program: PathBuf,
    /// Its arguments, such as the subcommand that calls [`worker::main`].
    pub args: Vec<std::ffi::OsString>,
    /// Variables set in its environment.
    pub envs: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    /// How video frames reach the worker.
    pub frames: FramePath,
}

/// How an isolated plugin's video frames reach its worker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FramePath {
    /// Through memory the host shares with the worker, read-only there; a run whose memory
    /// cannot be made or mapped falls back to the pipe, with one diagnostic.
    #[default]
    Shared,
    /// Through the worker's pipe, copied by the kernel.
    Pipe,
}

/// Where files supplied for resource slots may lie, links resolved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ResourceRoot {
    /// Anywhere the caller names.
    Any,
    /// Nowhere: a load that fills a slot is refused.
    #[default]
    None,
    /// Under this directory.
    Dir(PathBuf),
}

/// Linear memory a wasm plugin may grow to when the caller sets no cap.
pub const DEFAULT_MEMORY_BYTES: u64 = 1024 * 1024 * 1024;
/// The most memory a wasm plugin may have, the span its `i32` offsets address; a larger cap is
/// taken as this.
pub const MAX_MEMORY_BYTES: u64 = 1 << 31;
/// How long one wasm call may run when the caller sets no deadline.
pub const DEFAULT_CALL_DEADLINE: Duration = Duration::from_secs(300);

impl Default for Policy {
    fn default() -> Self {
        Self {
            allow_native: false,
            force_wasm: false,
            memory_bytes: DEFAULT_MEMORY_BYTES,
            call_deadline: DEFAULT_CALL_DEADLINE,
            resource_root: ResourceRoot::None,
            isolation: Isolation::InProcess,
            gpu_policy: GpuPolicy::Auto,
            gpu: GpuProbe::unavailable(),
            warm_workers: false,
            worker_pool: None,
            module_cache: None,
            compile: CompileLimits::default(),
        }
    }
}

/// The Rust target triple this build runs on, as manifests name native artifacts.
pub const TARGET: &str = env!("ALPHA2_HOST_PLUGINS_TARGET");

/// Picks a native artifact for `target` (a dynamic library, or a registered static library) when
/// the policy allows native code, else the wasm one.
///
/// # Errors
/// `PLUGIN_NATIVE_REFUSED` when only a native artifact runs here and native code is not allowed,
/// `PLUGIN_NO_ARTIFACT`, listing the offered targets, when none runs here.
pub fn select<'m>(
    manifest: &'m PluginManifest,
    policy: &Policy,
    target: &str,
) -> Result<&'m PluginArtifact, PluginError> {
    let cdylib = manifest.artifact(target, ArtifactKind::Cdylib);
    let staticlib = manifest
        .artifact(target, ArtifactKind::Staticlib)
        .filter(|_| StaticPluginRegistry::global().contains(&manifest.id, target));
    let native = if matches!(policy.isolation, Isolation::InProcess) {
        staticlib.or(cdylib)
    } else {
        cdylib.or(staticlib)
    };
    let wasm = manifest.artifact(WASM_TARGET, ArtifactKind::Wasm);
    match (native, wasm) {
        (Some(native), _) if policy.allow_native && !policy.force_wasm => Ok(native),
        (_, Some(wasm)) => Ok(wasm),
        (Some(_), None) if policy.force_wasm => Err(PluginError::new(
            codes::NO_ARTIFACT,
            format!(
                "{} has no wasm artifact; it offers {target} only",
                manifest.id
            ),
        )),
        (Some(_), None) => Err(PluginError::new(
            codes::NATIVE_REFUSED,
            format!(
                "{} runs here only as native code, which has the process's rights; allow native \
                 code for this plugin to run it",
                manifest.id
            ),
        )),
        (None, None) => {
            let offered = manifest
                .artifacts
                .iter()
                .map(|artifact| format!("{} ({:?})", artifact.target, artifact.kind).to_lowercase())
                .collect::<Vec<_>>();
            Err(PluginError::new(
                codes::NO_ARTIFACT,
                format!(
                    "{} has no artifact for {target} and no wasm artifact; it offers {}",
                    manifest.id,
                    offered.join(", ")
                ),
            ))
        }
    }
}

/// Hex SHA-256 of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// # Errors
/// `PLUGIN_HASH_MISMATCH` when `bytes` are not the `size` bytes with the pinned `sha256`.
pub fn verify(bytes: &[u8], sha256: &str, size: u64, what: &str) -> Result<(), PluginError> {
    if bytes.len() as u64 == size && sha256_hex(bytes) == sha256 {
        return Ok(());
    }
    Err(PluginError::new(
        codes::HASH_MISMATCH,
        format!("{what} does not match the length and SHA-256 the manifest pins"),
    ))
}

/// A file a [`Fetch`] supplied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fetched {
    /// Where its bytes are.
    pub path: PathBuf,
}

/// Where a plugin's files come from.
pub trait Fetch {
    /// The file a manifest's `url` names, a path under the manifest's directory or an `https:`
    /// URL. The loader checks its bytes against `sha256` and `bytes` itself.
    ///
    /// # Errors
    /// `PLUGIN_FETCH_FAILED`, or `PLUGIN_HASH_MISMATCH` when the fetcher checks too.
    fn fetch(&mut self, url: &str, sha256: &str, bytes: u64) -> Result<Fetched, PluginError>;

    /// Called before each part of a file the loader hashes, which may take minutes.
    ///
    /// # Errors
    /// [`CANCELLED`] to end the load.
    fn step(&mut self) -> Result<(), PluginError> {
        Ok(())
    }

    /// The file an earlier [`Self::prepare_native`] gave for the native artifact at `url`, if it is
    /// known to be unchanged; the artifact is then not read again.
    fn native_copy(&mut self, url: &str, sha256: &str) -> Option<PathBuf> {
        let _ = (url, sha256);
        None
    }

    /// The file to load for the native artifact read from `verified`, whose checked `bytes` have
    /// the pinned `sha256`. In process it is called only when this process has not loaded that
    /// artifact yet, and the library then stays loaded until the process exits; with
    /// [`Isolation::Child`] it is called for every run. A host loads its own copy of the bytes
    /// here, so the file it checked cannot be replaced before the load.
    ///
    /// # Errors
    /// `PLUGIN_LOAD_FAILED` when it cannot be prepared.
    fn prepare_native(
        &mut self,
        verified: &Path,
        bytes: &[u8],
        sha256: &str,
    ) -> Result<PathBuf, PluginError> {
        let _ = (bytes, sha256);
        Ok(verified.to_path_buf())
    }
}

/// Checks the file `fetch` gives for a pinned resource without keeping its bytes.
fn check_pinned(
    fetch: &mut dyn Fetch,
    url: &str,
    sha256: &str,
    size: u64,
) -> Result<resources::PinnedFile, PluginError> {
    let Fetched { path } = fetch.fetch(url, sha256, size)?;
    let known = VerifiedFiles::global();
    if known.length(&path, sha256) != Some(size) {
        let stamp = HashStamp::of(&path);
        let resources::Hashed {
            sha256: found,
            bytes: total,
            ..
        } = resources::hash_file(&path, size.saturating_add(1), || fetch.step(), |_, _| true)?;
        if total != size || found != sha256 {
            return Err(PluginError::new(
                codes::HASH_MISMATCH,
                format!(
                    "{} does not match the length and SHA-256 the manifest pins",
                    shown_url(url)
                ),
            ));
        }
        known.record(&path, sha256, stamp);
    }
    Ok(resources::PinnedFile {
        path,
        sha256: sha256.to_owned(),
        bytes: size,
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            use fmt::Write;
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

fn read_verified(
    fetch: &mut dyn Fetch,
    url: &str,
    sha256: &str,
    size: u64,
) -> Result<(PathBuf, Vec<u8>), PluginError> {
    use std::io::Read;
    let Fetched { path } = fetch.fetch(url, sha256, size)?;
    let failed = |error: std::io::Error| {
        PluginError::new(codes::FETCH_FAILED, format!("{}: {error}", path.display()))
    };
    let file = alpha2_os::open_regular(&path).map_err(failed)?;
    let length = file.metadata().map_err(failed)?.len();
    let mut bytes = Vec::with_capacity(usize::try_from(length.min(size)).unwrap_or(0));
    file.take(size.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    if bytes.len() as u64 > size {
        return Err(PluginError::new(
            codes::HASH_MISMATCH,
            format!(
                "{} does not match the length and SHA-256 the manifest pins",
                shown_url(url)
            ),
        ));
    }
    verify(&bytes, sha256, size, &shown_url(url))?;
    Ok((path, bytes))
}

/// The longest plugin log line written; the rest is cut.
const MAX_LOG_BYTES: usize = 2048;
/// Log text one run may write; later lines are dropped after one notice.
const LOG_BUDGET_BYTES: usize = 64 * 1024;
/// The longest `fail` message kept; the rest is cut.
const MAX_FAIL_BYTES: usize = 4096;

/// The first `max` of `bytes` as UTF-8 text, without a character the cut splits.
fn bounded_text(bytes: &[u8], max: usize) -> String {
    let mut kept = &bytes[..bytes.len().min(max)];
    if kept.len() < bytes.len()
        && let Err(error) = std::str::from_utf8(kept)
        && error.error_len().is_none()
    {
        kept = &kept[..error.valid_up_to()];
    }
    String::from_utf8_lossy(kept).into_owned()
}

/// What is left of a run's log budget.
#[derive(Debug)]
struct LogBudget {
    remaining: usize,
    exhausted: bool,
}

impl Default for LogBudget {
    fn default() -> Self {
        Self {
            remaining: LOG_BUDGET_BYTES,
            exhausted: false,
        }
    }
}

impl LogBudget {
    fn line(&mut self, message: &[u8]) -> Option<String> {
        if self.exhausted {
            return None;
        }
        let text = alpha2_os::one_line(&bounded_text(message, MAX_LOG_BYTES)).into_owned();
        if text.len() > self.remaining {
            self.exhausted = true;
            return Some(format!(
                "the plugin logged more than {LOG_BUDGET_BYTES} bytes; its further lines are dropped"
            ));
        }
        self.remaining -= text.len();
        Some(text)
    }

    /// Writes a plugin's diagnostic to standard error, where host diagnostics go; a closed stream
    /// drops it.
    fn log(&mut self, message: &[u8]) {
        if let Some(line) = self.line(message) {
            alpha2_os::diagnostic!("plugin: {line}");
        }
    }
}

/// What one plugin call emitted, or why it failed.
type Call = Result<Vec<Record>, ExtractorError>;

/// How the loader calls a plugin, whichever transport it came through.
trait Transport {
    fn describe(&mut self) -> Result<String, PluginError>;
    fn begin(&mut self, context: &[u8]) -> Call;
    fn pass(&mut self, pass: u32, direction: u32) -> Call;
    fn video(&mut self, time: i64, width: u32, height: u32, format: u32, data: &[u8]) -> Call;
    fn frame_buffer(&mut self, _len: usize) -> Option<&mut [u8]> {
        None
    }
    fn audio(&mut self, block: &AudioInput) -> Call;
    fn end(&mut self) -> Call;
    /// The supplied files the plugin read so far, sorted by name.
    fn supplied(&self) -> Vec<SuppliedFile>;
    fn discard(&mut self) {}
    #[cfg(test)]
    fn worker_pid(&self) -> Option<u32> {
        None
    }
}

const fn accepts_tag(kind: OutputKind, tag: u8) -> bool {
    match kind {
        OutputKind::Sample => tag == SAMPLE,
        OutputKind::Word => tag == WORD,
        OutputKind::Interval => tag == INTERVAL,
        OutputKind::Audio => tag == AUDIO_BLOCK,
        OutputKind::VideoMatte => tag == MASK_FRAME,
    }
}

const MAX_CALL_EMIT_BYTES: usize = 256 << 20;

const _: () = assert!(DEFAULT_MAX_AUDIO_CHANNELS == alpha2_media::MAX_AUDIO_CHANNELS);

/// Bounds on one emitted record: the widest sample, text, audio block and mask frame any output
/// takes.
const RECORD_LIMITS: Limits = Limits {
    max_values: MAX_DATA_CHANNELS * 4,
    max_text_bytes: MAX_DATA_LABEL_BYTES,
    max_audio_frames: DEFAULT_MAX_AUDIO_FRAMES,
    max_audio_channels: DEFAULT_MAX_AUDIO_CHANNELS,
    max_mask_pixels: DEFAULT_MAX_MASK_PIXELS,
};

/// What a call's emit and fail callbacks left, turned into the call's outcome.
#[derive(Debug, Default)]
struct Collected {
    records: Vec<Record>,
    /// Records each output took in this call, by output index.
    counts: Vec<usize>,
    bytes: usize,
    /// Why an emit of this call was refused; later emits of the call are refused at once.
    refusal: Option<String>,
    failure: Option<String>,
}

impl Collected {
    fn outcome(&mut self, status: i32) -> Call {
        let collected = std::mem::take(self);
        if let Some(reason) = collected.refusal {
            return Err(ExtractorError::with_code("INVALID_EMIT", reason));
        }
        match status {
            status::OK => Ok(collected.records),
            status::FAILED => {
                Err(ExtractorError::new(collected.failure.unwrap_or_else(
                    || "the plugin failed without saying why".to_owned(),
                )))
            }
            status::TRAPPED => Err(ExtractorError::with_code(
                codes::TRAPPED,
                "the plugin panicked; it caught the panic at its boundary",
            )),
            other => Err(ExtractorError::with_code(
                codes::TRAPPED,
                format!("the plugin returned the unknown status {other}"),
            )),
        }
    }

    fn refuse(&mut self, start: usize, start_bytes: usize, reason: String) -> i32 {
        for added in self.records.drain(start..) {
            if let Some(count) = self.counts.get_mut(usize::from(added.output())) {
                *count = count.saturating_sub(1);
            }
        }
        self.bytes = start_bytes;
        self.refusal = Some(reason);
        status::FAILED
    }

    /// Takes a batch whole, or refuses it and keeps nothing of it.
    fn emit(&mut self, batch: &[u8], caps: &[OutputCap]) -> i32 {
        self.emit_with_budget(batch, caps, MAX_CALL_EMIT_BYTES)
    }

    fn emit_with_budget(&mut self, batch: &[u8], caps: &[OutputCap], byte_budget: usize) -> i32 {
        if self.refusal.is_some() {
            return status::FAILED;
        }
        let start = self.records.len();
        let start_bytes = self.bytes;
        self.counts.resize(caps.len(), 0);
        let mut rest = batch;
        let mut index = 0_usize;
        while !rest.is_empty() {
            let (header, body, next_rest) = match split_record(rest, index) {
                Ok(parts) => parts,
                Err(error) => return self.refuse(start, start_bytes, error.to_string()),
            };
            if !matches!(
                header.tag,
                SAMPLE | WORD | INTERVAL | AUDIO_BLOCK | MASK_FRAME
            ) {
                return self.refuse(
                    start,
                    start_bytes,
                    format!("record {index}: unknown record tag"),
                );
            }
            let output = usize::from(header.output);
            let Some(cap) = caps.get(output) else {
                return self.refuse(
                    start,
                    start_bytes,
                    format!("the plugin emitted to output {output}, which it does not declare"),
                );
            };
            if !accepts_tag(cap.kind, header.tag) {
                return self.refuse(
                    start,
                    start_bytes,
                    format!(
                        "the plugin emitted an incompatible record to {} output {}",
                        cap.kind.label(),
                        cap.name
                    ),
                );
            }
            if self.counts[output] >= cap.items {
                return self.refuse(
                    start,
                    start_bytes,
                    format!(
                        "the plugin emitted more than {} items to output {} in one call",
                        cap.items, cap.name
                    ),
                );
            }
            let Some(next_bytes) = self.bytes.checked_add(header.body_len) else {
                return self.refuse(
                    start,
                    start_bytes,
                    format!("the plugin emitted more than {byte_budget} bytes in one call"),
                );
            };
            if next_bytes > byte_budget {
                return self.refuse(
                    start,
                    start_bytes,
                    format!("the plugin emitted more than {byte_budget} bytes in one call"),
                );
            }
            let record = match decode_body(header, body, index, RECORD_LIMITS) {
                Ok(record) => record,
                Err(error) => return self.refuse(start, start_bytes, error.to_string()),
            };
            self.counts[output] += 1;
            self.bytes = next_bytes;
            self.records.push(record);
            rest = next_rest;
            index += 1;
        }
        status::OK
    }
}

struct LoadedPlugin {
    descriptor: Descriptor,
    params: serde_json::Map<String, serde_json::Value>,
    slots_context: serde_json::Value,
    gpu_policy: GpuPolicy,
    gpu: GpuProbe,
    plugin: MadeByPlugin,
    transport: Box<dyn Transport>,
    native: bool,
    isolated: bool,
}

impl LoadedPlugin {
    const fn calls_are_bounded(&self) -> bool {
        !self.native || self.isolated
    }

    fn made_by(&self) -> MadeByPlugin {
        MadeByPlugin {
            supplied: self.transport.supplied(),
            ..self.plugin.clone()
        }
    }

    fn output_name(&self, output: u16) -> Result<&str, ExtractorError> {
        self.descriptor
            .outputs
            .get(usize::from(output))
            .map(OutputSpec::name)
            .ok_or_else(|| {
                ExtractorError::with_code(
                    "INVALID_EMIT",
                    format!("the plugin emitted to output {output}, which it does not declare"),
                )
            })
    }

    fn begin(&mut self, context: &RunContext) -> Result<(), ExtractorError> {
        let gpu = if self.native {
            match context.gpu {
                Some(hints) => hints,
                None => self.gpu.hints(self.gpu_policy),
            }
        } else {
            GpuHints::disabled()
        };
        let context = serde_json::json!({
            "range": context.range,
            "passes": context.passes,
            "from": context.from,
            "video": context.video.map(|(size, format)| {
                serde_json::json!({ "size": size, "format": format })
            }),
            "audio": context.audio.map(|(rate, channels, block_frames)| serde_json::json!({
                "rate": rate, "channels": channels, "block_frames": block_frames
            })),
            "frame_rate": context.frame_rate,
            "params": self.params,
            "supplied": self.slots_context,
            "gpu": gpu,
            "isolated": self.isolated,
        });
        let records = self.transport.begin(context.to_string().as_bytes())?;
        if let Err(error) = nothing_emitted(&records, "begin") {
            self.transport.discard();
            return Err(error);
        }
        Ok(())
    }

    fn pass(&mut self, pass: &PassInfo) -> Result<(), ExtractorError> {
        let way = match pass.direction {
            alpha2_engine::extract::Direction::Forward => direction::FORWARD,
            alpha2_engine::extract::Direction::Backward => direction::BACKWARD,
        };
        let index = u32::try_from(pass.pass).unwrap_or(u32::MAX);
        let records = self.transport.pass(index, way)?;
        if let Err(error) = nothing_emitted(&records, "a pass start") {
            self.transport.discard();
            return Err(error);
        }
        Ok(())
    }

    fn video(&mut self, frame: &VideoInput) -> Call {
        let format = match frame.format {
            VideoFormat::Rgba8 => video_format::RGBA8,
            VideoFormat::Luma8 => video_format::LUMA8,
        };
        self.transport.video(
            frame.time.ticks(),
            frame.width,
            frame.height,
            format,
            &frame.bytes,
        )
    }

    fn frame_buffer(&mut self, len: usize) -> Option<&mut [u8]> {
        self.transport.frame_buffer(len)
    }

    fn audio(&mut self, block: &AudioInput) -> Call {
        self.transport.audio(block)
    }

    fn end(&mut self) -> Call {
        self.transport.end()
    }
}

/// A loaded plugin, ready to run as an extractor.
pub struct PluginExtractor(LoadedPlugin);

impl fmt::Debug for PluginExtractor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PluginExtractor")
            .field("id", &self.0.descriptor.id)
            .field("plugin", &self.0.plugin)
            .finish_non_exhaustive()
    }
}

/// A loaded plugin, ready to run as a media processor.
pub struct PluginProcessor(LoadedPlugin);

impl fmt::Debug for PluginProcessor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PluginProcessor")
            .field("id", &self.0.descriptor.id)
            .field("plugin", &self.0.plugin)
            .finish_non_exhaustive()
    }
}

/// What a caller loads: a checked manifest and what one run of it takes.
#[derive(Clone, Copy, Debug)]
pub struct LoadRequest<'a> {
    /// The manifest, as [`parse_manifest`] read it.
    pub manifest: &'a PluginManifest,
    /// SHA-256 of the manifest's bytes, which the caller checked; the data records it lowercase.
    pub manifest_sha256: &'a str,
    /// The run's parameters.
    pub params: &'a serde_json::Map<String, serde_json::Value>,
    /// The file or directory the caller names for each resource slot it fills, by slot name.
    pub supplied: &'a BTreeMap<String, PathBuf>,
}

/// Loads the artifact `policy` picks from the request's manifest, fetching it, every non-lazy
/// pinned resource, and every `lazy` pinned resource matching `request.params` through `fetch`.
/// Slots are resolved before any download; their files are read only when the plugin asks for
/// them. Once `cancel` is set, the load stops before the next file, and a wasm call of the plugin
/// it returns or its [`Isolation::Child`] worker stops within about 50 ms. A module compile in a
/// worker ends once no load waits for it; one in this process goes on and serves the next load. A
/// native call in this process runs to its end.
///
/// # Errors
/// A [`PluginError`] for the first check that fails, [`CANCELLED`] once `cancel` is set.
pub fn load(
    request: LoadRequest<'_>,
    policy: &Policy,
    fetch: &mut dyn Fetch,
    cancel: &CancelToken,
) -> Result<PluginExtractor, PluginError> {
    load_kind(request, PluginKind::Extractor, policy, fetch, cancel).map(PluginExtractor)
}

/// Loads a `processor` plugin from `request`'s manifest, fetching the selected artifact, every
/// non-lazy pinned resource, and every `lazy` pinned resource matching `request.params`.
///
/// # Errors
/// A [`PluginError`] for the first check that fails, [`CANCELLED`] once `cancel` is set.
pub fn load_processor(
    request: LoadRequest<'_>,
    policy: &Policy,
    fetch: &mut dyn Fetch,
    cancel: &CancelToken,
) -> Result<PluginProcessor, PluginError> {
    load_kind(request, PluginKind::Processor, policy, fetch, cancel).map(PluginProcessor)
}

fn fetch_pinned_resources(
    manifest: &PluginManifest,
    params: &serde_json::Map<String, serde_json::Value>,
    fetch: &mut dyn Fetch,
    cancel: &CancelToken,
    resources: &mut resources::ResourceSet,
) -> Result<(), PluginError> {
    let matched_lazy: HashSet<&str> = resolve_lazy_resources(manifest, params)
        .into_iter()
        .map(|resource| resource.name.as_str())
        .collect();
    for resource in &manifest.resources {
        if cancel.is_cancelled() {
            return Err(PluginError::new(CANCELLED, "the plugin load was cancelled"));
        }
        let Some(pinned) = resource.pinned() else {
            continue;
        };
        if pinned.lazy && !matched_lazy.contains(resource.name.as_str()) {
            continue;
        }
        let file = check_pinned(fetch, &pinned.url, &pinned.sha256, pinned.bytes)?;
        resources.add_pinned(&resource.name, file);
    }
    Ok(())
}

fn load_kind(
    request: LoadRequest<'_>,
    expected_kind: PluginKind,
    policy: &Policy,
    fetch: &mut dyn Fetch,
    cancel: &CancelToken,
) -> Result<LoadedPlugin, PluginError> {
    let LoadRequest {
        manifest,
        manifest_sha256,
        params,
        supplied,
    } = request;
    if manifest.kind != expected_kind {
        let message = match expected_kind {
            PluginKind::Extractor => format!(
                "plugin {} is a processor and cannot be loaded as an extractor",
                manifest.id
            ),
            PluginKind::Processor => format!(
                "plugin {} is an extractor and cannot be loaded as a processor",
                manifest.id
            ),
        };
        return Err(PluginError::new(codes::LOAD_FAILED, message));
    }
    if let Some(why) = params_problem(&manifest.descriptor.params_schema, params) {
        return Err(PluginError::new(
            INVALID_INPUT,
            format!("invalid params: {why}"),
        ));
    }
    let artifact = select(manifest, policy, TARGET)?;
    let mut resources = resources::ResourceSet::resolve(
        manifest,
        supplied,
        &policy.resource_root,
        artifact.kind == ArtifactKind::Wasm,
    )?;
    fetch_pinned_resources(manifest, params, fetch, cancel, &mut resources)?;
    let slots_context = resources.context();
    if cancel.is_cancelled() {
        return Err(PluginError::new(CANCELLED, "the plugin load was cancelled"));
    }
    let caps = manifest.descriptor.output_caps();
    let native = matches!(
        artifact.kind,
        ArtifactKind::Cdylib | ArtifactKind::Staticlib
    );
    let gpu = if native && policy.gpu_policy != GpuPolicy::Off {
        policy.gpu.clone()
    } else {
        GpuProbe::unavailable()
    };
    let isolated =
        artifact.kind == ArtifactKind::Cdylib && matches!(policy.isolation, Isolation::Child(_));
    let mut transport: Box<dyn Transport> = match artifact.kind {
        ArtifactKind::Staticlib => static_transport(manifest, artifact, resources, caps, cancel)?,
        ArtifactKind::Wasm => {
            let (_, bytes) = read_verified(fetch, &artifact.url, &artifact.sha256, artifact.bytes)?;
            Box::new(wasm::WasmTransport::new(
                &manifest.id,
                &bytes,
                &artifact.sha256,
                resources::ResourceReader::new(resources, cancel.clone()),
                caps,
                policy,
                cancel.clone(),
            )?)
        }
        ArtifactKind::Cdylib => {
            library_transport(artifact, resources, caps, (policy, fetch, cancel))?
        }
    };
    let described: Descriptor = serde_json::from_str(&transport.describe()?).map_err(|error| {
        PluginError::new(
            codes::DESCRIPTOR_MISMATCH,
            format!("the artifact's descriptor does not parse: {error}"),
        )
    })?;
    if described != manifest.descriptor {
        return Err(PluginError::new(
            codes::DESCRIPTOR_MISMATCH,
            format!(
                "the artifact {} describes another plugin than the manifest",
                shown_url(&artifact.url)
            ),
        ));
    }
    Ok(LoadedPlugin {
        descriptor: described,
        params: params.clone(),
        slots_context,
        gpu_policy: policy.gpu_policy,
        gpu,
        plugin: MadeByPlugin {
            version: manifest.version.clone(),
            artifact_sha256: artifact.sha256.clone(),
            manifest_sha256: manifest_sha256.to_ascii_lowercase(),
            supplied: Vec::new(),
        },
        transport,
        native,
        isolated,
    })
}

fn static_transport(
    manifest: &PluginManifest,
    artifact: &PluginArtifact,
    resources: resources::ResourceSet,
    caps: Vec<OutputCap>,
    cancel: &CancelToken,
) -> Result<Box<dyn Transport>, PluginError> {
    let table = StaticPluginRegistry::global()
        .get(&manifest.id, &artifact.target)
        .ok_or_else(|| {
            PluginError::new(
                codes::NO_ARTIFACT,
                format!(
                    "{} has no registered static plugin for {}",
                    manifest.id, artifact.target
                ),
            )
        })?;
    Ok(Box::new(native::NativeTransport::new(
        native::NativeInstance::from_table(
            table,
            resources::ResourceReader::new(resources, cancel.clone()),
            caps,
            None,
        )?,
    )))
}

enum Library {
    Copy(PathBuf),
    Checked { path: PathBuf, bytes: Vec<u8> },
}

impl Library {
    fn find(fetch: &mut dyn Fetch, artifact: &PluginArtifact) -> Result<Self, PluginError> {
        if let Some(copy) = fetch.native_copy(&artifact.url, &artifact.sha256) {
            return Ok(Self::Copy(copy));
        }
        let (path, bytes) = read_verified(fetch, &artifact.url, &artifact.sha256, artifact.bytes)?;
        Ok(Self::Checked { path, bytes })
    }

    fn prepared(self, fetch: &mut dyn Fetch, sha256: &str) -> Result<PathBuf, PluginError> {
        match self {
            Self::Copy(copy) => Ok(copy),
            Self::Checked { path, bytes } => fetch.prepare_native(&path, &bytes, sha256),
        }
    }
}

fn library_transport(
    artifact: &PluginArtifact,
    resources: resources::ResourceSet,
    caps: Vec<OutputCap>,
    (policy, fetch, cancel): (&Policy, &mut dyn Fetch, &CancelToken),
) -> Result<Box<dyn Transport>, PluginError> {
    let library = Library::find(fetch, artifact)?;
    let Isolation::Child(command) = &policy.isolation else {
        return Ok(Box::new(native::NativeTransport::new(
            native::NativeInstance::new(
                &artifact.sha256,
                || library.prepared(fetch, &artifact.sha256),
                resources::ResourceReader::new(resources, cancel.clone()),
                caps,
                None,
            )?,
        )));
    };
    let library =
        std::path::absolute(library.prepared(fetch, &artifact.sha256)?).map_err(|error| {
            PluginError::new(codes::LOAD_FAILED, format!("the library path: {error}"))
        })?;
    if cancel.is_cancelled() {
        return Err(PluginError::new(CANCELLED, "the plugin load was cancelled"));
    }
    let pool = policy.worker_pool.as_ref().filter(|_| policy.warm_workers);
    let mut worker = match pool {
        Some(pool) => process::ProcessTransport::checkout(
            pool.clone(),
            process::PoolKey {
                artifact_sha256: artifact.sha256.clone(),
                gpu_policy: policy.gpu_policy,
                call_deadline: policy.call_deadline,
                command: command.clone(),
            },
            cancel,
        )?,
        None => process::ProcessTransport::spawn(command, cancel, policy.call_deadline)?,
    };
    worker.load(
        &wire::Load {
            library,
            sha256: artifact.sha256.clone(),
            check: !cfg!(target_os = "macos"),
            caps: caps.clone(),
            resources,
        },
        caps,
    )?;
    Ok(Box::new(worker))
}

impl PluginExtractor {
    /// Whether its calls end at the policy's call deadline: a wasm module's, and an isolated
    /// native library's; a native call in this process runs to its end.
    #[must_use]
    pub const fn calls_are_bounded(&self) -> bool {
        self.0.calls_are_bounded()
    }

    /// What `made_by.plugin` records for data this plugin makes, with the supplied files read
    /// so far; complete once the run has ended.
    #[must_use]
    pub fn made_by(&self) -> MadeByPlugin {
        self.0.made_by()
    }

    #[cfg(test)]
    pub(crate) fn worker_pid(&self) -> Option<u32> {
        self.0.transport.worker_pid()
    }

    fn deliver(&mut self, records: Vec<Record>, out: &mut Emitter) -> Result<(), ExtractorError> {
        let outcome = self.deliver_records(records, out);
        if outcome.is_err() {
            self.0.transport.discard();
        }
        outcome
    }

    fn deliver_records(
        &self,
        records: Vec<Record>,
        out: &mut Emitter,
    ) -> Result<(), ExtractorError> {
        for record in records {
            match record {
                Record::Sample {
                    output,
                    time,
                    values,
                } => out.sample(self.0.output_name(output)?, MediaTime(time), &values),
                Record::Word {
                    output,
                    start,
                    end,
                    text,
                    speaker,
                } => out.word(
                    self.0.output_name(output)?,
                    DataWord {
                        start: MediaTime(start),
                        end: MediaTime(end),
                        text,
                        speaker,
                    },
                ),
                Record::Interval {
                    output,
                    start,
                    end,
                    label,
                    score,
                } => out.interval(
                    self.0.output_name(output)?,
                    DataInterval {
                        start: MediaTime(start),
                        end: MediaTime(end),
                        label,
                        score,
                    },
                ),
                Record::AudioBlock { .. } | Record::MaskFrame { .. } => {
                    return Err(ExtractorError::with_code(
                        "INVALID_EMIT",
                        "an extractor may not emit media records",
                    ));
                }
            }
        }
        Ok(())
    }
}

impl PluginProcessor {
    /// Whether its calls end at the policy's call deadline: a wasm module's, and an isolated
    /// native library's; a native call in this process runs to its end.
    #[must_use]
    pub const fn calls_are_bounded(&self) -> bool {
        self.0.calls_are_bounded()
    }

    /// What `made_by.plugin` records for derived media this plugin makes, with the supplied files
    /// read so far; complete once the run has ended.
    #[must_use]
    pub fn made_by(&self) -> MadeByPlugin {
        self.0.made_by()
    }

    #[cfg(test)]
    pub(crate) fn worker_pid(&self) -> Option<u32> {
        self.0.transport.worker_pid()
    }

    fn deliver(
        &mut self,
        records: Vec<Record>,
        out: &mut ProcessEmitter,
    ) -> Result<(), ExtractorError> {
        let outcome = self.deliver_records(records, out);
        if outcome.is_err() {
            self.0.transport.discard();
        }
        outcome
    }

    fn deliver_records(
        &self,
        records: Vec<Record>,
        out: &mut ProcessEmitter,
    ) -> Result<(), ExtractorError> {
        for record in records {
            match record {
                Record::AudioBlock {
                    output,
                    start_sample,
                    frames,
                    rate,
                    channels,
                    samples,
                } => out.audio_block(
                    self.0.output_name(output)?,
                    start_sample,
                    frames,
                    rate,
                    channels,
                    samples,
                ),
                Record::MaskFrame {
                    output,
                    time,
                    width,
                    height,
                    format,
                    data,
                } => {
                    if format != mask_format::LUMA8 {
                        return Err(ExtractorError::with_code(
                            "INVALID_EMIT",
                            format!("unsupported mask frame format {format}"),
                        ));
                    }
                    out.mask_frame(
                        self.0.output_name(output)?,
                        MediaTime(time),
                        width,
                        height,
                        data,
                    );
                }
                Record::Sample { .. } | Record::Word { .. } | Record::Interval { .. } => {
                    return Err(ExtractorError::with_code(
                        "INVALID_EMIT",
                        "a processor may not emit data records",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Emits are taken only from frames, blocks and `end`.
fn nothing_emitted(records: &[Record], step: &str) -> Result<(), ExtractorError> {
    if records.is_empty() {
        Ok(())
    } else {
        Err(ExtractorError::with_code(
            "INVALID_EMIT",
            format!("the plugin emitted during {step}, which takes no emits"),
        ))
    }
}

impl Extractor for PluginExtractor {
    fn describe(&self) -> &Descriptor {
        &self.0.descriptor
    }

    fn begin(&mut self, context: &RunContext) -> Result<(), ExtractorError> {
        self.0.begin(context)
    }

    fn pass(&mut self, pass: &PassInfo) -> Result<(), ExtractorError> {
        self.0.pass(pass)
    }

    fn video(&mut self, frame: &VideoInput, out: &mut Emitter) -> Result<(), ExtractorError> {
        let records = self.0.video(frame)?;
        self.deliver(records, out)
    }

    fn frame_buffer(&mut self, len: usize) -> Option<&mut [u8]> {
        self.0.frame_buffer(len)
    }

    fn audio(&mut self, block: &AudioInput, out: &mut Emitter) -> Result<(), ExtractorError> {
        let records = self.0.audio(block)?;
        self.deliver(records, out)
    }

    fn end(&mut self, out: &mut Emitter) -> Result<(), ExtractorError> {
        let records = self.0.end()?;
        self.deliver(records, out)
    }

    fn discard(&mut self) {
        self.0.transport.discard();
    }
}

impl Processor for PluginProcessor {
    fn describe(&self) -> &Descriptor {
        &self.0.descriptor
    }

    fn begin(&mut self, context: &RunContext) -> Result<(), ExtractorError> {
        self.0.begin(context)
    }

    fn pass(&mut self, pass: &PassInfo) -> Result<(), ExtractorError> {
        self.0.pass(pass)
    }

    fn video(
        &mut self,
        frame: &VideoInput,
        out: &mut ProcessEmitter,
    ) -> Result<(), ExtractorError> {
        let records = self.0.video(frame)?;
        self.deliver(records, out)
    }

    fn frame_buffer(&mut self, len: usize) -> Option<&mut [u8]> {
        self.0.frame_buffer(len)
    }

    fn audio(
        &mut self,
        block: &AudioInput,
        out: &mut ProcessEmitter,
    ) -> Result<(), ExtractorError> {
        let records = self.0.audio(block)?;
        self.deliver(records, out)
    }

    fn end(&mut self, out: &mut ProcessEmitter) -> Result<(), ExtractorError> {
        let records = self.0.end()?;
        self.deliver(records, out)
    }

    fn discard(&mut self) {
        self.0.transport.discard();
    }
}
