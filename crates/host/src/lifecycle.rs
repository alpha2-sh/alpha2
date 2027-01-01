//! Whether `serve` takes new requests, and the soft limits after which it retires.
//!
//! The host decides when a new process would serve better than itself and reports `draining`;
//! a client only follows. Limits on what the whole process holds (memory, handles) are compared
//! only at an answer after which nothing runs, so they never count a running request's share.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::PROTOCOL_VERSION;
use crate::frame_output::unsent_attachment_bytes;
use crate::serve_io::Responder;

/// How long a draining host keeps answering `HOST_RETIRING` for a client that has not closed its
/// input yet.
pub(crate) const DRAIN_GRACE: Duration = Duration::from_secs(5);

const DEFAULT_MAX_MEMORY_SHARE: f64 = 0.5;
const DEFAULT_MAX_MEMORY_GROWTH_BYTES: u64 = 1 << 30;
const DEFAULT_MAX_REQUESTS: u64 = 100_000;
const DEFAULT_MAX_HANDLES: u64 = 4096;
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_MAX_RUNNING: usize = 1;

/// `serve`'s flags.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ServeOptions {
    pub limits: SoftLimits,
    /// How many requests run at once at most.
    pub max_running: usize,
    /// Extraction's step timeout and plugin limits.
    pub extract: crate::extract_request::ExtractOptions,
}

impl ServeOptions {
    /// Reads `serve`'s flags over the defaults.
    ///
    /// # Errors
    /// An unknown flag, a missing value or one out of range.
    pub(crate) fn from_args(args: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut max_running = DEFAULT_MAX_RUNNING;
        let mut extract = crate::extract_request::ExtractOptions::default();
        let mut plugins = crate::plugin_policy::PluginPolicy::DEFAULT;
        let mut rest = Vec::new();
        let mut args = args.into_iter();
        while let Some(flag) = args.next() {
            let mut number = |what: &str| -> Result<u64, String> {
                let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
                value
                    .parse::<u64>()
                    .map_err(|_| format!("{flag} takes {what}, got {value}"))
            };
            if flag == "--extract-step-timeout" {
                let millis = number("milliseconds")?;
                extract.step_timeout = (millis > 0).then(|| Duration::from_millis(millis));
            } else if flag == "--plugin-call-timeout" {
                let millis = number("milliseconds")?;
                if millis == 0 {
                    return Err(format!("{flag} takes milliseconds from 1"));
                }
                extract.plugin_call_deadline = Duration::from_millis(millis);
            } else if flag == "--plugin-memory-limit" {
                let bytes = number("bytes")?;
                let most = alpha2_host_plugins::MAX_MEMORY_BYTES;
                if bytes == 0 || bytes > most {
                    return Err(format!("{flag} takes bytes from 1 to {most}"));
                }
                extract.plugin_memory_bytes = bytes;
            } else if matches!(
                flag.as_str(),
                "--plugins"
                    | "--plugin-origins"
                    | "--plugin-root"
                    | "--plugin-isolation"
                    | "--plugin-resource-root"
                    | "--plugin-private-addresses"
                    | "--plugin-gpu"
                    | "--plugin-warm-workers"
            ) {
                let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
                match flag.as_str() {
                    "--plugins" => plugins.set_mode(&value)?,
                    "--plugin-origins" => plugins.set_origins(&value)?,
                    "--plugin-isolation" => plugins.set_isolation(&value)?,
                    "--plugin-resource-root" => plugins.set_resource_root(&value)?,
                    "--plugin-private-addresses" => plugins.set_private_addresses(&value)?,
                    "--plugin-gpu" => plugins.set_gpu(&value)?,
                    "--plugin-warm-workers" => plugins.set_warm_workers(&value)?,
                    _ => plugins.set_root(&value)?,
                }
            } else if flag == "--max-running" {
                let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
                max_running = value
                    .parse::<usize>()
                    .ok()
                    .filter(|count| *count > 0)
                    .ok_or_else(|| format!("{flag} takes a count from 1, got {value}"))?;
            } else {
                rest.push(flag);
            }
        }
        let limits = SoftLimits::from_args(rest)?;
        if limits.max_requests == Some(1) {
            plugins.warm_workers = false;
        }
        if plugins != crate::plugin_policy::DEFAULT_POLICY {
            // Read once per process; the leak keeps the options `Copy`.
            extract.plugins = Box::leak(Box::new(plugins));
        }
        Ok(Self {
            limits,
            max_running,
            extract,
        })
    }
}

/// `None` turns a limit off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SoftLimits {
    pub max_memory_share: Option<f64>,
    pub max_memory_growth_bytes: Option<u64>,
    pub max_requests: Option<u64>,
    pub max_handles: Option<u64>,
    pub idle_timeout: Option<Duration>,
}

impl Default for SoftLimits {
    fn default() -> Self {
        // Half the descriptor limit leaves room for the request that crosses the limit.
        let handles = alpha2_os::open_file_limit().map_or(DEFAULT_MAX_HANDLES, |limit| {
            DEFAULT_MAX_HANDLES.min(limit / 2)
        });
        Self {
            max_memory_share: Some(DEFAULT_MAX_MEMORY_SHARE),
            max_memory_growth_bytes: Some(DEFAULT_MAX_MEMORY_GROWTH_BYTES),
            max_requests: Some(DEFAULT_MAX_REQUESTS),
            max_handles: Some(handles.max(1)),
            idle_timeout: Some(DEFAULT_IDLE_TIMEOUT),
        }
    }
}

impl SoftLimits {
    #[cfg(test)]
    pub(crate) const OFF: Self = Self {
        max_memory_share: None,
        max_memory_growth_bytes: None,
        max_requests: None,
        max_handles: None,
        idle_timeout: None,
    };

    /// Reads `serve`'s flags over the defaults; `0` turns a limit off.
    ///
    /// # Errors
    /// An unknown flag, a missing value or one out of range.
    pub(crate) fn from_args(args: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut limits = Self::default();
        let mut args = args.into_iter();
        while let Some(flag) = args.next() {
            let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
            let count = || {
                value
                    .parse::<u64>()
                    .map_err(|_| format!("{flag} takes a whole number, got {value}"))
            };
            match flag.as_str() {
                "--max-memory-share" => {
                    let share = value
                        .parse::<f64>()
                        .ok()
                        .filter(|share| (0.0..=1.0).contains(share))
                        .ok_or_else(|| {
                            format!("{flag} takes a fraction from 0 to 1, got {value}")
                        })?;
                    limits.max_memory_share = (share > 0.0).then_some(share);
                }
                "--max-memory-growth" => limits.max_memory_growth_bytes = nonzero(count()?),
                "--max-requests" => limits.max_requests = nonzero(count()?),
                "--max-handles" => limits.max_handles = nonzero(count()?),
                "--idle-timeout" => {
                    limits.idle_timeout = nonzero(count()?).map(Duration::from_millis);
                }
                _ => return Err(format!("unknown serve flag {flag}")),
            }
        }
        Ok(limits)
    }

    fn to_json(self) -> Value {
        json!({
            "maxMemoryShare": self.max_memory_share,
            "maxMemoryGrowthBytes": self.max_memory_growth_bytes,
            "maxRequests": self.max_requests,
            "maxHandles": self.max_handles,
            "idleTimeoutMs": self.idle_timeout.map(|limit| limit.as_millis()),
        })
    }
}

impl SoftLimits {
    /// The first limit `life` and `usage` are over. Memory and handles are the whole process's,
    /// so they are compared only while nothing runs.
    fn over(self, life: &Life, usage: &Usage) -> Option<DrainReason> {
        let quiet = life.running == 0;
        #[allow(clippy::cast_precision_loss)]
        if let (true, Some(share), Some(footprint), Some(capacity)) = (
            quiet,
            self.max_memory_share,
            usage.footprint,
            usage.capacity,
        ) && footprint as f64 > share * capacity as f64
        {
            return Some(DrainReason::Memory);
        }
        if let (true, Some(growth), Some(footprint), Some(baseline)) = (
            quiet,
            self.max_memory_growth_bytes,
            usage.footprint,
            life.baseline_footprint,
        ) && footprint.saturating_sub(baseline) > growth
        {
            return Some(DrainReason::MemoryGrowth);
        }
        if self
            .max_requests
            .is_some_and(|limit| life.requests_served >= limit)
        {
            return Some(DrainReason::Requests);
        }
        if let (true, Some(limit), Some(open)) = (quiet, self.max_handles, usage.handles)
            && open > limit
        {
            return Some(DrainReason::Handles);
        }
        None
    }
}

const fn nonzero(value: u64) -> Option<u64> {
    if value == 0 { None } else { Some(value) }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HostState {
    Ready,
    Draining,
}

impl HostState {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Draining => "draining",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DrainReason {
    Memory,
    MemoryGrowth,
    Requests,
    Handles,
    Idle,
    DeviceLost,
    ThreadsAbandoned,
    Terminating,
    InputClosed,
    /// A request panicked; shared state may be as the unwind left it.
    Defect,
    Replaced,
}

impl DrainReason {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::MemoryGrowth => "memory-growth",
            Self::Requests => "requests",
            Self::Handles => "handles",
            Self::Idle => "idle",
            Self::DeviceLost => "device-lost",
            Self::ThreadsAbandoned => "threads-abandoned",
            Self::Terminating => "terminating",
            Self::InputClosed => "input-closed",
            Self::Defect => "defect",
            Self::Replaced => "replaced",
        }
    }

    /// The process cannot run another request and exits once it has answered.
    pub(crate) const fn exits_at_once(self) -> bool {
        matches!(self, Self::DeviceLost | Self::ThreadsAbandoned)
    }
}

/// What the renderer the host made says about itself.
pub(crate) struct RendererFacts {
    pub renderer: &'static str,
    pub fallback: Option<String>,
    pub hardware_decode_fallback: Option<String>,
}

#[cfg_attr(
    not(all(target_os = "linux", feature = "hwencode")),
    allow(dead_code, reason = "only a Linux host makes a second device")
)]
pub(crate) struct LostGpu {
    pub name: String,
    pub reason: String,
}

#[derive(Default)]
struct Life {
    draining: Option<(DrainReason, Instant)>,
    requests_served: u64,
    running: usize,
    /// Taken at the first answer after which nothing runs, and again after the renderer is made.
    baseline_footprint: Option<u64>,
    /// A request's panic was caught.
    defect: bool,
    renderer: Option<RendererFacts>,
    lost_gpus: Vec<LostGpu>,
    degradations_sent: usize,
}

/// Shared by the request thread, which changes it, and the reader thread, which answers `status`.
pub(crate) struct Lifecycle {
    limits: SoftLimits,
    life: Mutex<Life>,
    degradations: fn() -> Vec<Value>,
}

impl Lifecycle {
    pub(crate) fn new(limits: SoftLimits) -> Self {
        Self {
            limits,
            life: Mutex::default(),
            degradations: if cfg!(test) {
                Vec::new
            } else {
                process_degradations
            },
        }
    }

    fn lock(&self) -> MutexGuard<'_, Life> {
        self.life.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) const fn idle_timeout(&self) -> Option<Duration> {
        self.limits.idle_timeout
    }

    pub(crate) fn state(&self) -> HostState {
        if self.lock().draining.is_some() {
            HostState::Draining
        } else {
            HostState::Ready
        }
    }

    /// When the host started draining, if it has.
    pub(crate) fn draining_since(&self) -> Option<(DrainReason, Instant)> {
        self.lock().draining
    }

    pub(crate) fn set_renderer(&self, facts: RendererFacts) {
        let mut life = self.lock();
        if life.renderer.replace(facts).is_none() {
            life.baseline_footprint = None;
        }
    }

    #[cfg(any(test, all(target_os = "linux", feature = "hwencode")))]
    pub(crate) fn note_first_loss_of_gpu(&self, lost: LostGpu) {
        alpha2_os::diagnostic!("alpha2-host lost the GPU {}: {}", lost.name, lost.reason);
        let mut life = self.lock();
        if life
            .lost_gpus
            .iter()
            .all(|earlier| earlier.name != lost.name)
        {
            life.lost_gpus.push(lost);
        }
    }

    fn all_degradations(&self) -> Vec<Value> {
        let mut all = (self.degradations)();
        all.extend(self.lock().lost_gpus.iter().map(
            |lost| json!({ "kind": "gpu", "name": lost.name, "on": null, "reason": lost.reason }),
        ));
        all
    }

    pub(crate) fn record_defect(&self) {
        self.lock().defect = true;
    }

    pub(crate) fn defect(&self) -> bool {
        self.lock().defect
    }

    pub(crate) fn begin_request(&self) {
        self.lock().running += 1;
    }

    /// Counts the answer and returns the first soft limit the host is over after it, if any.
    pub(crate) fn end_request(&self) -> Option<DrainReason> {
        self.end_with(&Usage::now())
    }

    fn end_with(&self, usage: &Usage) -> Option<DrainReason> {
        let mut life = self.lock();
        life.running = life.running.saturating_sub(1);
        life.requests_served += 1;
        if life.running == 0 && life.baseline_footprint.is_none() {
            life.baseline_footprint = usage.footprint;
        }
        self.limits.over(&life, usage)
    }

    #[cfg(test)]
    fn over_limit(&self, usage: &Usage) -> Option<DrainReason> {
        self.limits.over(&self.lock(), usage)
    }

    /// Moves to `draining` and writes the `state` message. A host already draining keeps its
    /// first reason and writes nothing.
    ///
    /// # Errors
    /// When the output refuses the message.
    pub(crate) fn drain(
        &self,
        reason: DrainReason,
        out: &Responder,
    ) -> Result<(), crate::protocol::HostError> {
        {
            let mut life = self.lock();
            if life.draining.is_some() {
                return Ok(());
            }
            life.draining = Some((reason, Instant::now()));
        }
        out.send(&self.state_message())
    }

    pub(crate) fn announce_degradations(
        &self,
        out: &Responder,
    ) -> Result<(), crate::protocol::HostError> {
        self.announce(&self.all_degradations(), out)
    }

    fn announce(
        &self,
        degradations: &[Value],
        out: &Responder,
    ) -> Result<(), crate::protocol::HostError> {
        {
            let mut life = self.lock();
            if life.draining.is_some() || degradations.len() <= life.degradations_sent {
                return Ok(());
            }
            life.degradations_sent = degradations.len();
        }
        let mut message = self.state_message_with(degradations);
        if message["state"] == HostState::Ready.as_str() {
            message["reason"] = json!("degraded");
        }
        out.send(&message)
    }

    /// `{type: "state", state, reason, details}` as the host is now.
    pub(crate) fn state_message(&self) -> Value {
        let degradations = self.all_degradations();
        self.lock().degradations_sent = degradations.len();
        self.state_message_with(&degradations)
    }

    fn state_message_with(&self, degradations: &[Value]) -> Value {
        let mut message = self.status_with(degradations);
        message["protocolVersion"] = json!(PROTOCOL_VERSION);
        message["type"] = json!("state");
        message
    }

    /// `{state, reason, details}` as the host is now.
    pub(crate) fn status(&self) -> Value {
        self.status_with(&self.all_degradations())
    }

    fn status_with(&self, degradations: &[Value]) -> Value {
        let memory = alpha2_os::process_memory();
        let capacity = alpha2_os::memory_capacity().effective_limit();
        let handles = alpha2_os::open_handles();
        let life = self.lock();
        let (state, reason) = match life.draining {
            Some((reason, _)) => (HostState::Draining, reason.as_str()),
            None => (HostState::Ready, "started"),
        };
        let renderer = life.renderer.as_ref();
        json!({
            "state": state.as_str(),
            "reason": reason,
            "details": {
                "hostVersion": env!("CARGO_PKG_VERSION"),
                "projectSchemaVersion": alpha2_model::CURRENT_SCHEMA_VERSION,
                "activity": if life.running == 0 { "idle" } else { "busy" },
                "runningRequests": life.running,
                "requestsServed": life.requests_served,
                "memory": {
                    "residentBytes": memory.resident_bytes,
                    "footprintBytes": memory.footprint_bytes.or(memory.resident_bytes),
                    "baselineBytes": life.baseline_footprint,
                    "capacityBytes": capacity,
                },
                "openHandles": handles,
                "renderer": renderer.map(|facts| facts.renderer),
                "rendererFallback": renderer.and_then(|facts| facts.fallback.clone()),
                "hardwareDecodeFallback":
                    renderer.and_then(|facts| facts.hardware_decode_fallback.clone()),
                "degradations": degradations,
                "limits": self.limits.to_json(),
            },
        })
    }
}

/// What the soft limits are compared with.
struct Usage {
    footprint: Option<u64>,
    capacity: Option<u64>,
    handles: Option<u64>,
}

impl Usage {
    fn now() -> Self {
        Self {
            footprint: kept_bytes(footprint_bytes()),
            capacity: alpha2_os::memory_capacity().effective_limit(),
            handles: alpha2_os::open_handles(),
        }
    }
}

fn kept_bytes(footprint: Option<u64>) -> Option<u64> {
    footprint.map(|bytes| bytes.saturating_sub(unsent_attachment_bytes()))
}

/// The footprint, else resident memory where the system reports no footprint.
fn footprint_bytes() -> Option<u64> {
    let memory = alpha2_os::process_memory();
    memory.footprint_bytes.or(memory.resident_bytes)
}

/// What this process has lost that a new process would have again.
fn process_degradations() -> Vec<Value> {
    let encoders = alpha2_host_media::probe_cache::lost_encoders()
        .into_iter()
        .map(|lost| {
            json!({
                "kind": "encoder",
                "name": lost.name,
                "on": lost.on,
                "reason": lost.reason,
            })
        });
    crate::render_cache::abandoned_directories()
        .iter()
        .map(|directory| {
            json!({
                "kind": "render-cache",
                "name": directory.display().to_string(),
                "on": null,
                "reason": "a thread is stuck in its filesystem",
            })
        })
        .chain(encoders)
        .collect()
}

static ANNOUNCED: OnceLock<(Arc<Lifecycle>, Arc<Responder>)> = OnceLock::new();

/// Lets a termination that ends the process say so first ([`announce_termination`]).
pub(crate) fn install(lifecycle: &Arc<Lifecycle>, out: &Arc<Responder>) {
    let _ = ANNOUNCED.set((Arc::clone(lifecycle), Arc::clone(out)));
}

/// What `serve` installed, for a thread that answers outside a request's own.
pub(crate) fn served() -> Option<&'static (Arc<Lifecycle>, Arc<Responder>)> {
    ANNOUNCED.get()
}

const LAST_STATE_WAIT: Duration = Duration::from_secs(1);

pub(crate) fn announce_termination() {
    if let Some((lifecycle, out)) = ANNOUNCED.get() {
        {
            let mut life = lifecycle.lock();
            if life.draining.is_some() {
                return;
            }
            life.draining = Some((DrainReason::Terminating, Instant::now()));
        }
        let _ = out.send_within(&lifecycle.state_message(), LAST_STATE_WAIT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn serve_flags_override_the_defaults_and_zero_turns_a_limit_off() {
        let limits = SoftLimits::from_args(args(
            "--max-memory-share 0.25 --max-memory-growth 0 --max-requests 3 --max-handles 0 --idle-timeout 50",
        ))
        .expect("flags");
        assert_eq!(limits.max_memory_share, Some(0.25));
        assert_eq!(limits.max_memory_growth_bytes, None);
        assert_eq!(limits.max_requests, Some(3));
        assert_eq!(limits.max_handles, None);
        assert_eq!(limits.idle_timeout, Some(Duration::from_millis(50)));
        assert_eq!(SoftLimits::from_args(args("")), Ok(SoftLimits::default()));
        let options =
            ServeOptions::from_args(args("--max-requests 3 --max-running 4")).expect("flags");
        assert_eq!(options.max_running, 4);
        assert_eq!(options.limits.max_requests, Some(3));
        assert_eq!(
            ServeOptions::from_args(args("")).expect("none").max_running,
            DEFAULT_MAX_RUNNING
        );
        assert!(ServeOptions::from_args(args("--max-running 0")).is_err());
        for refused in [
            "--max-memory-share 2",
            "--max-requests -1",
            "--max-requests",
            "--idle-timeout soon",
            "--restart-often 1",
        ] {
            assert!(SoftLimits::from_args(args(refused)).is_err(), "{refused}");
        }
    }

    #[test]
    fn the_plugin_policy_flags_set_mode_origins_and_root() {
        use crate::plugin_policy::{Origin, Origins, PluginMode, PrivateAddresses, Root};
        let policy = |flags: &str| ServeOptions::from_args(args(flags)).map(|o| o.extract.plugins);
        let default = policy("").expect("none");
        assert_eq!(*default, crate::plugin_policy::PluginPolicy::DEFAULT);
        assert_eq!(default.mode, PluginMode::Wasm);
        assert_eq!(default.origins, Origins::None);
        assert_eq!(default.root, Root::None);
        assert_eq!(default.private_addresses, PrivateAddresses::Refuse);
        for (flag, mode) in [
            ("off", PluginMode::Off),
            ("wasm", PluginMode::Wasm),
            ("native", PluginMode::Native),
        ] {
            assert_eq!(policy(&format!("--plugins {flag}")).expect(flag).mode, mode);
        }
        assert_eq!(
            policy("--plugin-origins none").expect("none").origins,
            Origins::None
        );
        assert_eq!(
            policy("--plugin-origins manifest")
                .expect("manifest")
                .origins,
            Origins::ManifestOnly
        );
        let listed =
            policy("--plugin-origins https://A.example,https://b.example:8443/").expect("list");
        assert_eq!(
            listed.origins,
            Origins::List(vec![
                Origin::of_url("https://a.example").expect("origin"),
                Origin::of_url("https://b.example:8443").expect("origin"),
            ])
        );
        assert_eq!(
            policy("--plugin-private-addresses allow")
                .expect("allow")
                .private_addresses,
            PrivateAddresses::Allow
        );
        assert_eq!(
            policy("--plugin-private-addresses refuse")
                .expect("refuse")
                .private_addresses,
            PrivateAddresses::Refuse
        );
        assert_eq!(policy("--plugin-root any").expect("any").root, Root::Any);
        assert_eq!(policy("--plugin-root none").expect("none").root, Root::None);
        let here = std::env::current_dir().expect("cwd");
        assert_eq!(
            policy("--plugin-root .").expect("relative").root,
            Root::Dir(std::fs::canonicalize(&here).expect("canonical"))
        );
        for refused in [
            "--plugins all",
            "--plugins",
            "--plugin-origins http://a.example",
            "--plugin-origins https://a.example/path",
            "--plugin-origins https://user@a.example",
            "--plugin-origins https://a.example:port",
            "--plugin-origins https://a.example,",
            "--plugin-root /a/directory/that/does/not/exist",
            "--plugin-isolation none",
            "--plugin-isolation",
            "--plugin-resource-root /a/directory/that/does/not/exist",
            "--plugin-resource-root",
            "--plugin-private-addresses some",
            "--plugin-private-addresses",
        ] {
            assert!(policy(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn the_isolation_and_resource_root_flags_default_to_a_worker_and_no_supplied_files() {
        use crate::plugin_policy::PluginIsolation;
        use alpha2_host_plugins::ResourceRoot;
        let policy = |flags: &str| ServeOptions::from_args(args(flags)).map(|o| o.extract.plugins);
        let default = policy("").expect("default");
        assert_eq!(default.isolation, PluginIsolation::Process);
        assert_eq!(default.resource_root, ResourceRoot::None);
        assert_eq!(
            policy("--plugin-isolation in-process")
                .expect("in-process")
                .isolation,
            PluginIsolation::InProcess
        );
        assert_eq!(
            policy("--plugin-resource-root any")
                .expect("any")
                .resource_root,
            ResourceRoot::Any
        );
        assert_eq!(
            policy("--plugin-resource-root .")
                .expect("relative")
                .resource_root,
            ResourceRoot::Dir(std::fs::canonicalize(".").expect("cwd"))
        );
    }

    #[test]
    fn the_gpu_and_warm_workers_flags_and_single_request_limit() {
        use alpha2_host_plugins::GpuPolicy;
        let policy = |flags: &str| ServeOptions::from_args(args(flags)).map(|o| o.extract.plugins);
        let default = policy("").expect("default");
        assert_eq!(default.gpu, GpuPolicy::Auto);
        assert!(default.warm_workers);

        for (flag, expected) in [
            ("auto", GpuPolicy::Auto),
            ("off", GpuPolicy::Off),
            ("force", GpuPolicy::Force),
        ] {
            assert_eq!(
                policy(&format!("--plugin-gpu {flag}")).expect(flag).gpu,
                expected
            );
        }

        assert!(policy("--plugin-warm-workers on").expect("on").warm_workers);
        assert!(
            !policy("--plugin-warm-workers off")
                .expect("off")
                .warm_workers
        );

        assert!(!policy("--max-requests 1").expect("one").warm_workers);
        assert!(
            !policy("--max-requests 1 --plugin-warm-workers on")
                .expect("one with on")
                .warm_workers
        );
        assert!(policy("--max-requests 2").expect("two").warm_workers);

        for refused in [
            "--plugin-gpu yes",
            "--plugin-gpu",
            "--plugin-warm-workers yes",
            "--plugin-warm-workers true",
            "--plugin-warm-workers",
        ] {
            assert!(policy(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn the_plugin_memory_limit_is_at_most_2_gib() {
        let options =
            ServeOptions::from_args(args("--plugin-memory-limit 2147483648")).expect("flags");
        assert_eq!(options.extract.plugin_memory_bytes, 1 << 31);
        for refused in [
            "--plugin-memory-limit 0",
            "--plugin-memory-limit 2147483649",
        ] {
            assert!(ServeOptions::from_args(args(refused)).is_err(), "{refused}");
        }
    }

    #[test]
    fn an_encoder_turned_off_by_a_probe_timeout_is_named_as_lost() {
        use alpha2_host_media::probe_cache::{Keep, KeptAnswers, bounded_kept_probe};
        static ANSWER: Mutex<KeptAnswers<(), Result<(), String>>> = Mutex::new(KeptAnswers::new());
        let ask = |limit, probe: Box<dyn FnOnce() + Send>| {
            bounded_kept_probe(&ANSWER, "a_test_encoder", "a GPU", limit, move || {
                probe();
                (Ok(()), Keep::Process)
            })
        };
        let (finish, held) = std::sync::mpsc::channel::<()>();
        let refusal = ask(
            Duration::from_millis(50),
            Box::new(move || {
                let _ = held.recv();
            }),
        )
        .expect_err("a probe held past its limit");
        finish.send(()).expect("the probe still runs");
        let again = ask(Duration::from_secs(5), Box::new(|| ()));
        assert_eq!(again, Err(refusal), "a healthy probe is not asked");
        assert!(
            process_degradations()
                .iter()
                .any(|lost| lost["kind"] == "encoder"
                    && lost["name"] == "a_test_encoder"
                    && lost["on"] == "a GPU"),
            "a new process would have the encoder again"
        );
    }

    #[test]
    fn each_soft_limit_drains_the_host() {
        const MIB: u64 = 1 << 20;
        let usage = |footprint: u64, handles: u64| Usage {
            footprint: Some(footprint * MIB),
            capacity: Some(1000 * MIB),
            handles: Some(handles),
        };
        let limits = SoftLimits {
            max_memory_share: Some(0.5),
            max_memory_growth_bytes: Some(100 * MIB),
            max_requests: Some(2),
            max_handles: Some(50),
            idle_timeout: None,
        };
        let lifecycle = Lifecycle::new(limits);
        lifecycle.begin_request();
        let _ = lifecycle.end_request();
        lifecycle.lock().baseline_footprint = Some(200 * MIB);
        assert_eq!(lifecycle.over_limit(&usage(300, 50)), None);
        assert_eq!(
            lifecycle.over_limit(&usage(501, 0)),
            Some(DrainReason::Memory)
        );
        assert_eq!(
            lifecycle.over_limit(&usage(301, 0)),
            Some(DrainReason::MemoryGrowth)
        );
        assert_eq!(
            lifecycle.over_limit(&usage(300, 51)),
            Some(DrainReason::Handles)
        );
        lifecycle.begin_request();
        let _ = lifecycle.end_request();
        assert_eq!(
            lifecycle.over_limit(&usage(300, 0)),
            Some(DrainReason::Requests)
        );
        let off = Lifecycle::new(SoftLimits::OFF);
        assert_eq!(off.over_limit(&usage(999, 1 << 20)), None);
    }

    #[test]
    fn by_default_a_host_serves_a_hundred_thousand_requests() {
        let options = ServeOptions::from_args(args("")).expect("no flags");
        let lifecycle = Lifecycle::new(options.limits);
        let usage = Usage {
            footprint: Some(1 << 20),
            capacity: Some(1 << 30),
            handles: Some(1),
        };
        for served in 1..100_000 {
            lifecycle.begin_request();
            assert_eq!(lifecycle.end_with(&usage), None, "after {served}");
        }
        lifecycle.begin_request();
        assert_eq!(lifecycle.end_with(&usage), Some(DrainReason::Requests));
    }

    #[test]
    fn memory_and_handles_are_compared_only_when_nothing_runs() {
        const MIB: u64 = 1 << 20;
        let usage = |footprint: u64, handles: u64| Usage {
            footprint: Some(footprint * MIB),
            capacity: Some(1000 * MIB),
            handles: Some(handles),
        };
        let limits = SoftLimits {
            max_memory_share: Some(0.5),
            max_memory_growth_bytes: Some(100 * MIB),
            max_requests: None,
            max_handles: Some(50),
            idle_timeout: None,
        };
        let lifecycle = Lifecycle::new(limits);
        lifecycle.begin_request();
        lifecycle.begin_request();
        // Another request still runs: what the process holds is partly its.
        assert_eq!(lifecycle.end_with(&usage(900, 500)), None);
        assert_eq!(lifecycle.lock().baseline_footprint, None);
        assert_eq!(lifecycle.end_with(&usage(200, 10)), None);
        assert_eq!(lifecycle.lock().baseline_footprint, Some(200 * MIB));
        lifecycle.begin_request();
        lifecycle.begin_request();
        assert_eq!(lifecycle.end_with(&usage(400, 10)), None);
        assert_eq!(
            lifecycle.end_with(&usage(400, 10)),
            Some(DrainReason::MemoryGrowth)
        );
        let handles = Lifecycle::new(limits);
        handles.begin_request();
        handles.begin_request();
        assert_eq!(handles.end_with(&usage(10, 51)), None);
        assert_eq!(handles.end_with(&usage(10, 51)), Some(DrainReason::Handles));
        let counted = Lifecycle::new(SoftLimits {
            max_requests: Some(1),
            ..limits
        });
        counted.begin_request();
        counted.begin_request();
        assert_eq!(
            counted.end_with(&usage(900, 500)),
            Some(DrainReason::Requests)
        );
    }

    #[test]
    fn the_memory_baseline_is_taken_again_after_the_renderer_is_made() {
        const MIB: u64 = 1 << 20;
        let usage = |footprint: u64| Usage {
            footprint: Some(footprint * MIB),
            capacity: Some(1000 * MIB),
            handles: Some(1),
        };
        let lifecycle = Lifecycle::new(SoftLimits {
            max_memory_growth_bytes: Some(100 * MIB),
            ..SoftLimits::OFF
        });
        lifecycle.begin_request();
        assert_eq!(lifecycle.end_with(&usage(50)), None);
        assert_eq!(lifecycle.lock().baseline_footprint, Some(50 * MIB));
        lifecycle.set_renderer(RendererFacts {
            renderer: "gpu",
            fallback: None,
            hardware_decode_fallback: None,
        });
        assert_eq!(lifecycle.lock().baseline_footprint, None);
        lifecycle.begin_request();
        assert_eq!(lifecycle.end_with(&usage(400)), None);
        assert_eq!(lifecycle.lock().baseline_footprint, Some(400 * MIB));
        lifecycle.begin_request();
        assert_eq!(
            lifecycle.end_with(&usage(501)),
            Some(DrainReason::MemoryGrowth)
        );
    }

    #[test]
    fn a_reply_that_waits_for_its_client_is_no_memory_growth() {
        const MIB: u64 = 1 << 20;
        let usage = |footprint: u64| Usage {
            footprint: kept_bytes(Some(footprint * MIB)),
            capacity: None,
            handles: None,
        };
        let lifecycle = Lifecycle::new(SoftLimits {
            max_memory_growth_bytes: Some(300 * MIB),
            ..SoftLimits::OFF
        });
        lifecycle.lock().baseline_footprint = Some(200 * MIB);
        let reply = crate::frame_output::UnsentAttachment::from(
            alpha2_host_protocol::host_frames::Attachment {
                kind: "image/png".to_owned(),
                bytes: vec![0; 600 << 20],
            },
        );
        lifecycle.begin_request();
        assert_eq!(lifecycle.end_with(&usage(900)), None);
        drop(reply);
        lifecycle.begin_request();
        assert_eq!(
            lifecycle.end_with(&usage(900)),
            Some(DrainReason::MemoryGrowth)
        );
    }

    #[test]
    fn the_first_answer_sets_the_memory_baseline() {
        let lifecycle = Lifecycle::new(SoftLimits::OFF);
        assert_eq!(
            lifecycle.status()["details"]["memory"]["baselineBytes"],
            Value::Null
        );
        lifecycle.begin_request();
        assert_eq!(lifecycle.status()["details"]["activity"], "busy");
        let _ = lifecycle.end_request();
        let details = &lifecycle.status()["details"];
        assert_eq!(details["activity"], "idle");
        assert_eq!(details["requestsServed"], 1);
        assert!(
            details["memory"]["baselineBytes"].as_u64().is_some(),
            "{details}"
        );
    }

    #[test]
    fn the_state_and_the_status_name_the_project_schema_version() {
        let lifecycle = Lifecycle::new(SoftLimits::default());
        for details in [
            &lifecycle.state_message()["details"],
            &lifecycle.status()["details"],
        ] {
            assert_eq!(
                details["projectSchemaVersion"],
                alpha2_model::CURRENT_SCHEMA_VERSION,
                "{details}"
            );
            assert_eq!(
                details["hostVersion"],
                env!("CARGO_PKG_VERSION"),
                "{details}"
            );
        }
    }

    #[test]
    fn a_new_loss_is_announced_once_and_the_host_stays_ready() {
        let loss = |name: &str| json!({ "kind": "encoder", "name": name, "on": "a GPU" });
        let captured = crate::serve_io::Captured::default();
        let out = captured.responder();
        let lifecycle = Lifecycle::new(SoftLimits::default());
        let announced = || crate::serve_io::messages_of(&captured.bytes());
        lifecycle.announce(&[], &out).expect("announce");
        assert_eq!(announced().len(), 0);
        let first = [loss("a_vaapi")];
        lifecycle.announce(&first, &out).expect("announce");
        lifecycle.announce(&first, &out).expect("announce");
        let messages = announced();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].0["type"], "state");
        assert_eq!(messages[0].0["state"], "ready");
        assert_eq!(messages[0].0["reason"], "degraded");
        assert_eq!(messages[0].0["details"]["degradations"], json!(first));
        assert_eq!(lifecycle.state(), HostState::Ready);
        let second = [loss("a_vaapi"), loss("b_vaapi")];
        lifecycle.announce(&second, &out).expect("announce");
        let messages = announced();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].0["details"]["degradations"], json!(second));
        lifecycle.drain(DrainReason::Idle, &out).expect("drain");
        lifecycle
            .announce(&[loss("a"), loss("b"), loss("c")], &out)
            .expect("announce");
        assert_eq!(announced().len(), 3, "a draining host says nothing more");
    }

    #[test]
    fn a_draining_host_keeps_its_first_reason_and_reports_it() {
        let captured = crate::serve_io::Captured::default();
        let out = captured.responder();
        let lifecycle = Lifecycle::new(SoftLimits::default());
        assert_eq!(lifecycle.state(), HostState::Ready);
        assert_eq!(lifecycle.status()["reason"], "started");
        lifecycle.drain(DrainReason::Idle, &out).expect("drain");
        lifecycle.drain(DrainReason::Requests, &out).expect("drain");
        assert_eq!(lifecycle.state(), HostState::Draining);
        let messages = crate::serve_io::messages_of(&captured.bytes());
        assert_eq!(messages.len(), 1);
        let message = &messages[0].0;
        assert_eq!(message["type"], "state");
        assert_eq!(message["state"], "draining");
        assert_eq!(message["reason"], "idle");
        assert_eq!(message["details"]["activity"], "idle");
        assert_eq!(
            message["details"]["limits"]["maxRequests"],
            DEFAULT_MAX_REQUESTS
        );
        assert_eq!(message["details"]["hostVersion"], env!("CARGO_PKG_VERSION"));
        assert_eq!(
            lifecycle.status()["details"]["hostVersion"],
            env!("CARGO_PKG_VERSION")
        );
    }
}
