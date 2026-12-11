//! Packs the first-party plugins under `plugins/first-party` and runs them through the host's
//! plugin loader, as an embedder would.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock, PoisonError};

use alpha2_host_plugins::{
    Fetch, Fetched, FramePath, GpuEnvironment, GpuPolicy, Isolation, PluginError, Policy,
    WorkerCommand, WorkerPool, worker,
};
use alpha2_test_support::plugins::Prepacked;

/// The manifest hash the tests pass as the caller's check; the loaded plugin's data records it.
pub const MANIFEST_SHA256: &str =
    "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

/// The ignored test a test binary that uses [`isolated`] defines, calling [`run_as_worker`].
pub const WORKER_TEST: &str = "run_as_worker";

const WORKER_ENV: &str = "ALPHA2_TEST_PLUGIN_WORKER";

/// The directory `plugins/first-party/<name>` packs to, packed once per test process, or its pack
/// in `ALPHA2_PLUGINS_DIR` ([`Prepacked::with_native`]) when present.
///
/// # Panics
/// When pack fails; the message carries the packer's exit status and standard error.
pub fn packed(name: &'static str) -> PathBuf {
    static PACKED: Mutex<BTreeMap<&str, PathBuf>> = Mutex::new(BTreeMap::new());
    let mut packed = PACKED.lock().unwrap_or_else(PoisonError::into_inner);
    packed
        .entry(name)
        .or_insert_with(|| {
            if let Some(prepacked) = Prepacked::with_native(&format!("first-party/{name}")) {
                return prepacked.dir;
            }
            let plugins = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
            let out = plugins.join(format!("target/tmp/{name}-packed"));
            let output = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
                .args(["run", "--release", "--manifest-path"])
                .arg(plugins.join("Cargo.toml"))
                .arg("--target-dir")
                .arg(plugins.join("target"))
                .args(["-p", "alpha2-plugin-pack", "--"])
                .arg(plugins.join("first-party").join(name))
                .arg("--out")
                .arg(&out)
                .env_remove("CARGO_TARGET_DIR")
                .output()
                .expect("cargo runs");
            assert!(
                output.status.success(),
                "plugins/first-party/{name} does not pack ({}):\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            out
        })
        .clone()
}

/// Fetches the files of the packed first-party plugin it names.
pub struct Packed(pub &'static str);

impl Fetch for Packed {
    fn fetch(&mut self, url: &str, _sha256: &str, _bytes: u64) -> Result<Fetched, PluginError> {
        Ok(Fetched {
            path: packed(self.0).join(url),
            local: true,
        })
    }
}

/// The default policy with native artifacts allowed, run in this process.
#[must_use]
pub fn native_allowed() -> Policy {
    Policy {
        allow_native: true,
        ..Policy::default()
    }
}

/// [`native_allowed`] with each run in a worker: this test binary running [`WORKER_TEST`].
///
/// # Panics
/// When the test binary's path is unknown.
#[must_use]
pub fn isolated() -> Policy {
    Policy {
        isolation: Isolation::Child(WorkerCommand {
            program: std::env::current_exe().expect("test binary"),
            args: [
                "--exact",
                WORKER_TEST,
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ]
            .map(Into::into)
            .to_vec(),
            envs: vec![(WORKER_ENV.into(), "1".into())],
            frames: FramePath::Shared,
        }),
        ..native_allowed()
    }
}

/// Probes the host's hardware GPU once per test process for plugin GPU tests.
#[must_use]
pub fn probed_gpu() -> GpuEnvironment {
    static GPU: OnceLock<GpuEnvironment> = OnceLock::new();
    *GPU.get_or_init(|| {
        let info = pollster::block_on(alpha2_gpu::probe_plugin_gpu(None));
        GpuEnvironment::from_parts(info.allowed, info.adapter_class.into(), info.backend.into())
    })
}

/// [`isolated`] with warm worker pooling and the given GPU environment and policy.
///
/// # Panics
/// When the test binary's path is unknown.
#[must_use]
pub fn isolated_warm(pool: &WorkerPool, gpu: GpuEnvironment, gpu_policy: GpuPolicy) -> Policy {
    Policy {
        gpu_policy,
        gpu: gpu.into(),
        warm_workers: true,
        worker_pool: Some(pool.clone()),
        ..isolated()
    }
}

/// Serves as the plugin worker when [`isolated`] started this process; otherwise returns.
pub fn run_as_worker() {
    if std::env::var_os(WORKER_ENV).is_some() {
        worker::main();
    }
}
