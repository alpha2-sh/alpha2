//! What the operator who starts `serve` allows plugins, read once from its flags. A request
//! chooses inside this policy and cannot widen it.

use std::path::{Path, PathBuf};

use alpha2_host_plugins::{GpuEnvironment, GpuPolicy, PluginError, ResourceRoot, codes};

pub use crate::net_policy::PrivateAddresses;
pub use crate::origin::Origin;

/// Whether plugins run, and which kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginMode {
    /// No plugin runs.
    Off,
    /// Only wasm artifacts run; a request's `allow_native` is ignored.
    Wasm,
    /// A request may also run a native artifact with `allow_native`.
    Native,
}

/// Where plugin files may be fetched from over the network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origins {
    /// A manifest from any `https:` origin; its files and redirects only on that origin.
    ManifestOnly,
    /// No network fetch.
    None,
    /// Manifests, files and redirects only on these origins, and across them.
    List(Vec<Origin>),
}

/// Where local manifests may lie.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Root {
    /// Anywhere.
    Any,
    /// Nowhere: only `https:` manifests.
    None,
    /// Under this canonical directory, after links are resolved.
    Dir(PathBuf),
}

/// The hidden subcommand a host runs a native plugin in, as its own child.
pub const PLUGIN_WORKER: &str = "plugin-worker";

fn worker_arguments() -> Vec<std::ffi::OsString> {
    #[cfg(not(test))]
    {
        vec![PLUGIN_WORKER.into()]
    }
    #[cfg(test)]
    {
        [
            "--exact",
            TEST_WORKER,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]
        .map(Into::into)
        .to_vec()
    }
}

fn worker_environment() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    #[cfg(not(test))]
    {
        Vec::new()
    }
    #[cfg(test)]
    {
        vec![(TEST_WORKER_ENV.into(), "1".into())]
    }
}

#[cfg(test)]
pub const TEST_WORKER: &str = "tests::plugins::plugin_worker_child";

#[cfg(test)]
pub const TEST_WORKER_ENV: &str = "ALPHA2_TEST_PLUGIN_WORKER";

/// Where native artifacts run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginIsolation {
    /// In a worker process per run, `alpha2-host plugin-worker`.
    Process,
    /// In the host process.
    InProcess,
}

/// The operator's plugin policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginPolicy {
    /// `--plugins`.
    pub mode: PluginMode,
    /// `--plugin-origins`.
    pub origins: Origins,
    /// `--plugin-root`.
    pub root: Root,
    /// `--plugin-isolation`.
    pub isolation: PluginIsolation,
    /// `--plugin-resource-root`.
    pub resource_root: ResourceRoot,
    /// `--plugin-private-addresses`.
    pub private_addresses: PrivateAddresses,
    /// `--plugin-gpu`.
    pub gpu: GpuPolicy,
    /// `--plugin-warm-workers`.
    pub warm_workers: bool,
}

fn refused(message: impl Into<String>) -> PluginError {
    PluginError::new(codes::REFUSED, message)
}

impl PluginPolicy {
    /// What `capabilities` reports of the policy: `mode`, whether a request may fill a resource
    /// slot (`slots`), where native artifacts run (`isolation`), and the resolved GPU capability.
    #[must_use]
    pub fn capabilities_json(&self, gpu: GpuEnvironment) -> serde_json::Value {
        let hints = gpu.hints(self.gpu);
        serde_json::json!({
            "mode": match self.mode {
                PluginMode::Off => "off",
                PluginMode::Wasm => "wasm",
                PluginMode::Native => "native",
            },
            "slots": self.mode != PluginMode::Off && self.resource_root != ResourceRoot::None,
            "isolation": match self.isolation {
                PluginIsolation::Process => "process",
                PluginIsolation::InProcess => "in-process",
            },
            "gpu": {
                "allowed": hints.allowed,
                "adapterClass": hints.adapter_class,
                "backend": hints.backend,
            },
        })
    }

    /// A host started without plugin flags.
    pub const DEFAULT: Self = Self {
        mode: PluginMode::Wasm,
        origins: Origins::None,
        root: Root::None,
        isolation: PluginIsolation::Process,
        resource_root: ResourceRoot::None,
        private_addresses: PrivateAddresses::Refuse,
        gpu: GpuPolicy::Auto,
        warm_workers: true,
    };

    /// Reads `--plugins`.
    pub(crate) fn set_mode(&mut self, value: &str) -> Result<(), String> {
        self.mode = match value {
            "off" => PluginMode::Off,
            "wasm" => PluginMode::Wasm,
            "native" => PluginMode::Native,
            _ => return Err(format!("--plugins takes off, wasm or native, got {value}")),
        };
        Ok(())
    }

    /// Reads `--plugin-origins`.
    pub(crate) fn set_origins(&mut self, value: &str) -> Result<(), String> {
        self.origins = match value {
            "none" => Origins::None,
            "manifest" => Origins::ManifestOnly,
            _ => {
                let list = value
                    .split(',')
                    .map(|entry| Origin::parse(entry.trim(), "--plugin-origins"))
                    .collect::<Result<Vec<_>, _>>()?;
                Origins::List(list)
            }
        };
        Ok(())
    }

    pub(crate) fn set_private_addresses(&mut self, value: &str) -> Result<(), String> {
        self.private_addresses = match value {
            "refuse" => PrivateAddresses::Refuse,
            "allow" => PrivateAddresses::Allow,
            _ => {
                return Err(format!(
                    "--plugin-private-addresses takes refuse or allow, got {value}"
                ));
            }
        };
        Ok(())
    }

    /// Reads `--plugin-root`; a directory must exist and is resolved against the working directory.
    pub(crate) fn set_root(&mut self, value: &str) -> Result<(), String> {
        self.root = match value {
            "any" => Root::Any,
            "none" => Root::None,
            directory => Root::Dir(std::fs::canonicalize(directory).map_err(|error| {
                format!("--plugin-root takes any, none or a directory, got {directory}: {error}")
            })?),
        };
        Ok(())
    }

    /// Reads `--plugin-isolation`.
    pub(crate) fn set_isolation(&mut self, value: &str) -> Result<(), String> {
        self.isolation = match value {
            "process" => PluginIsolation::Process,
            "in-process" => PluginIsolation::InProcess,
            _ => {
                return Err(format!(
                    "--plugin-isolation takes process or in-process, got {value}"
                ));
            }
        };
        Ok(())
    }

    /// Reads `--plugin-resource-root`; a directory must exist and resolves against the cwd.
    pub(crate) fn set_resource_root(&mut self, value: &str) -> Result<(), String> {
        self.resource_root = match value {
            "any" => ResourceRoot::Any,
            "none" => ResourceRoot::None,
            directory => ResourceRoot::Dir(std::fs::canonicalize(directory).map_err(|error| {
                format!(
                    "--plugin-resource-root takes none, any or a directory, got {directory}: \
                     {error}"
                )
            })?),
        };
        Ok(())
    }

    pub(crate) fn set_gpu(&mut self, value: &str) -> Result<(), String> {
        self.gpu = match value {
            "auto" => GpuPolicy::Auto,
            "off" => GpuPolicy::Off,
            "force" => GpuPolicy::Force,
            _ => {
                return Err(format!(
                    "--plugin-gpu takes auto, off or force, got {value}"
                ));
            }
        };
        Ok(())
    }

    pub(crate) fn set_warm_workers(&mut self, value: &str) -> Result<(), String> {
        self.warm_workers = match value {
            "on" => true,
            "off" => false,
            _ => {
                return Err(format!(
                    "--plugin-warm-workers takes on or off, got {value}"
                ));
            }
        };
        Ok(())
    }

    /// Where a native artifact runs under `--plugin-isolation`.
    ///
    /// # Errors
    /// `PLUGIN_LOAD_FAILED` when this host cannot name its own program.
    pub fn isolation(&self) -> Result<alpha2_host_plugins::Isolation, PluginError> {
        use alpha2_host_plugins::{FramePath, Isolation, WorkerCommand};
        Ok(match self.isolation {
            PluginIsolation::InProcess => Isolation::InProcess,
            PluginIsolation::Process => Isolation::Child(WorkerCommand {
                program: std::env::current_exe().map_err(|error| {
                    PluginError::new(
                        codes::LOAD_FAILED,
                        format!(
                            "the host cannot name its own program for a plugin worker: {error}"
                        ),
                    )
                })?,
                args: worker_arguments(),
                envs: worker_environment(),
                frames: FramePath::Shared,
            }),
        })
    }

    /// Refuses every plugin under `--plugins off`.
    ///
    /// # Errors
    /// `PLUGIN_REFUSED`.
    pub fn allows_plugins(&self) -> Result<(), PluginError> {
        if self.mode == PluginMode::Off {
            return Err(refused(
                "this host was started with --plugins off, so it runs no plugin",
            ));
        }
        Ok(())
    }

    /// Whether a request's `allow_native` takes effect.
    #[must_use]
    pub fn allows_native(&self) -> bool {
        self.mode == PluginMode::Native
    }

    /// Checks the URL of a manifest before it is contacted.
    ///
    /// # Errors
    /// `PLUGIN_REFUSED` naming `--plugin-origins`.
    pub fn check_manifest_url(&self, url: &str) -> Result<Origin, PluginError> {
        let origin = Origin::of_url(url).ok_or_else(|| {
            refused(format!(
                "{}: not an https: URL with a host",
                crate::plugin_fetch::shown_url(url)
            ))
        })?;
        match &self.origins {
            Origins::ManifestOnly => Ok(origin),
            Origins::None => Err(refused(
                "this host was started with --plugin-origins none, so it fetches no plugin over \
                 the network",
            )),
            Origins::List(list) if list.contains(&origin) => Ok(origin),
            Origins::List(_) => Err(refused(format!(
                "{origin} is not an origin this host was started with in --plugin-origins"
            ))),
        }
    }

    /// Checks the path of a local manifest before it is read and returns its canonical path.
    ///
    /// # Errors
    /// `PLUGIN_REFUSED` naming `--plugin-root`, or `PLUGIN_FETCH_FAILED` when the path cannot be
    /// resolved under `--plugin-root any`.
    pub fn check_manifest_path(&self, path: &Path) -> Result<PathBuf, PluginError> {
        match &self.root {
            Root::Any => std::fs::canonicalize(path).map_err(|error| {
                PluginError::new(codes::FETCH_FAILED, format!("{}: {error}", path.display()))
            }),
            Root::None => Err(refused(
                "this host was started with --plugin-root none, so it reads no local manifest",
            )),
            Root::Dir(root) => match std::fs::canonicalize(path) {
                Ok(resolved) if resolved.starts_with(root) => Ok(resolved),
                _ => Err(refused(format!(
                    "{}: not under the directory this host was started with in --plugin-root",
                    path.display()
                ))),
            },
        }
    }

    /// Whether a plugin file or a redirect hop may be fetched from `origin`, for a manifest from
    /// `manifest` (`None` for a local manifest).
    #[must_use]
    pub fn allows_origin(&self, origin: &Origin, manifest: Option<&Origin>) -> bool {
        match &self.origins {
            Origins::ManifestOnly => manifest == Some(origin),
            Origins::None => false,
            Origins::List(list) => list.contains(origin),
        }
    }

    /// Why `origin` was refused, naming the flag.
    #[must_use]
    pub fn origin_refusal(&self, url: &str, origin: Option<&Origin>) -> PluginError {
        match (&self.origins, origin) {
            (_, None) => refused(format!("{url}: only https: URLs are fetched")),
            (Origins::None, _) => refused(format!(
                "{url}: this host was started with --plugin-origins none"
            )),
            (Origins::ManifestOnly, Some(origin)) => refused(format!(
                "{url}: {origin} is not the manifest's own origin; list it in --plugin-origins to \
                 fetch from it"
            )),
            (Origins::List(_), Some(origin)) => refused(format!(
                "{url}: {origin} is not an origin this host was started with in --plugin-origins"
            )),
        }
    }
}

impl Default for PluginPolicy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The policy of a host started without plugin flags.
pub static DEFAULT_POLICY: PluginPolicy = PluginPolicy::DEFAULT;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_origin_is_the_lower_case_host_and_port_of_an_https_url() {
        let origin = |url| Origin::of_url(url).map(|origin| origin.to_string());
        assert_eq!(
            origin("https://Example.COM/p/m.json?x"),
            Some("https://example.com".to_owned())
        );
        assert_eq!(
            origin("https://user:pw@example.com:8443"),
            Some("https://example.com:8443".to_owned())
        );
        assert_eq!(
            origin("https://example.com:443/"),
            origin("https://example.com")
        );
        assert_eq!(
            origin("https://[::1]:9/a"),
            Some("https://[::1]:9".to_owned())
        );
        for refused in [
            "http://example.com/",
            "https:///a",
            "https://a:x/",
            "file:///a",
        ] {
            assert_eq!(origin(refused), None, "{refused}");
        }
    }

    #[test]
    fn capabilities_json_reports_gpu_hints_and_off_forces_disallowed() {
        use alpha2_host_plugins::{AdapterClass, GpuBackend, GpuEnvironment, GpuPolicy};

        let hardware = GpuEnvironment::from_parts(true, AdapterClass::Discrete, GpuBackend::Vulkan);
        let auto = PluginPolicy::DEFAULT;
        assert_eq!(
            auto.capabilities_json(hardware),
            serde_json::json!({
                "mode": "wasm",
                "slots": false,
                "isolation": "process",
                "gpu": {
                    "allowed": true,
                    "adapterClass": "discrete",
                    "backend": "vulkan",
                },
            })
        );

        let force = PluginPolicy {
            gpu: GpuPolicy::Force,
            ..PluginPolicy::DEFAULT
        };
        assert_eq!(
            force.capabilities_json(hardware)["gpu"],
            serde_json::json!({
                "allowed": true,
                "adapterClass": "discrete",
                "backend": "vulkan",
            })
        );

        let off = PluginPolicy {
            gpu: GpuPolicy::Off,
            ..PluginPolicy::DEFAULT
        };
        assert_eq!(
            off.capabilities_json(hardware)["gpu"],
            serde_json::json!({
                "allowed": false,
                "adapterClass": "discrete",
                "backend": "vulkan",
            })
        );

        let apple = GpuEnvironment::from_parts(true, AdapterClass::AppleUnified, GpuBackend::Metal);
        assert_eq!(
            auto.capabilities_json(apple)["gpu"],
            serde_json::json!({
                "allowed": true,
                "adapterClass": "apple_unified",
                "backend": "metal",
            })
        );

        let unavailable = GpuEnvironment::unavailable();
        assert_eq!(
            force.capabilities_json(unavailable)["gpu"],
            serde_json::json!({
                "allowed": false,
                "adapterClass": "none",
                "backend": "none",
            })
        );
    }
}
