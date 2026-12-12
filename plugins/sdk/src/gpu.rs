#[cfg(all(feature = "testing", not(target_arch = "wasm32")))]
use std::cell::RefCell;
use std::fmt;

use alpha2_plugin_abi::log_level;
use serde::{Deserialize, Serialize};

use crate::{Emitter, Error, Host};

/// Host GPU preference for a plugin run.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuPreference {
    /// Let the plugin choose based on workload and adapter class.
    #[default]
    Auto,
    /// Prefer GPU execution when allowed and suitable for the workload.
    Gpu,
    /// Prefer CPU execution.
    Cpu,
}

/// Hardware class of the host's detected GPU adapter.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterClass {
    /// Dedicated discrete GPU.
    Discrete,
    /// Apple Silicon unified-memory GPU.
    AppleUnified,
    /// Integrated GPU sharing system memory.
    Integrated,
    /// Mobile GPU.
    Mobile,
    /// No usable GPU adapter detected.
    #[default]
    None,
}

/// Graphics or compute backend reported by the host.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuBackend {
    /// Vulkan backend.
    Vulkan,
    /// Metal backend.
    Metal,
    /// Direct3D 12 backend.
    Dx12,
    /// No GPU backend available.
    #[default]
    None,
}

/// Host GPU policy and detected adapter metadata passed in `Context::gpu`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct GpuHints {
    /// Whether GPU execution is allowed by host policy.
    pub allowed: bool,
    /// Host GPU preference.
    pub preference: GpuPreference,
    /// Detected GPU adapter class.
    pub adapter_class: AdapterClass,
    /// Detected GPU backend.
    pub backend: GpuBackend,
}

impl Default for GpuHints {
    fn default() -> Self {
        Self {
            allowed: false,
            preference: GpuPreference::Cpu,
            adapter_class: AdapterClass::None,
            backend: GpuBackend::None,
        }
    }
}

/// Workload profile a plugin supplies when resolving CPU vs GPU execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum GpuWorkload {
    /// Small or sequential model where CPU is preferred under automatic selection.
    CpuPreferred,
    /// Compact vision model suited to discrete and Apple unified GPUs under automatic selection.
    CompactVision,
    /// Heavy compute model suited to discrete, Apple unified, integrated, and mobile GPUs.
    Heavy,
}

/// Resolved execution device for a plugin run.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum DeviceChoice {
    /// Execute on the CPU.
    Cpu,
    /// Execute on the GPU.
    Gpu,
}

impl DeviceChoice {
    /// Resolves CPU or GPU execution from `params.device`, host `gpu` hints, and `workload`.
    ///
    /// # Errors
    /// `param_device` is not `"auto"`, `"cpu"`, or `"gpu"`, or `"gpu"` is requested when GPU
    /// execution is not allowed by the host.
    pub fn resolve(
        param_device: Option<&str>,
        gpu: Option<&GpuHints>,
        workload: GpuWorkload,
    ) -> Result<Self, Error> {
        let hints = gpu.copied().unwrap_or_default();
        match param_device {
            Some("cpu") => Ok(Self::Cpu),
            Some("gpu") => {
                if cfg!(target_arch = "wasm32") || !hints.allowed {
                    Err(Error::new(
                        "params.device is \"gpu\", but GPU execution is not allowed by the host",
                    ))
                } else {
                    Ok(Self::Gpu)
                }
            }
            None | Some("auto") => {
                if cfg!(target_arch = "wasm32") || !hints.allowed {
                    return Ok(Self::Cpu);
                }
                match (hints.preference, workload) {
                    (GpuPreference::Cpu, _) | (_, GpuWorkload::CpuPreferred) => Ok(Self::Cpu),
                    (GpuPreference::Gpu, GpuWorkload::CompactVision | GpuWorkload::Heavy) => {
                        Ok(Self::Gpu)
                    }
                    (GpuPreference::Auto, GpuWorkload::CompactVision) => {
                        Ok(match hints.adapter_class {
                            AdapterClass::Discrete | AdapterClass::AppleUnified => Self::Gpu,
                            AdapterClass::Integrated
                            | AdapterClass::Mobile
                            | AdapterClass::None => Self::Cpu,
                        })
                    }
                    (GpuPreference::Auto, GpuWorkload::Heavy) => Ok(match hints.adapter_class {
                        AdapterClass::Discrete
                        | AdapterClass::AppleUnified
                        | AdapterClass::Integrated
                        | AdapterClass::Mobile => Self::Gpu,
                        AdapterClass::None => Self::Cpu,
                    }),
                }
            }
            Some(other) => Err(Error::new(format!(
                "params.device must be auto, cpu, or gpu, not {other:?}"
            ))),
        }
    }
}

/// Resolved execution mode distinguishing automatic GPU fallback from forced GPU.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ExecutionMode {
    /// Execute on CPU only.
    Cpu,
    /// Prefer GPU with fallback to CPU on initialization, preparation, or first inference failure.
    GpuAuto,
    /// Require GPU; any GPU error fails the run.
    GpuRequired,
}

impl ExecutionMode {
    /// Resolves an execution mode from `params.device`, host `gpu` hints, and `workload`.
    ///
    /// # Errors
    /// Returns the same errors as [`DeviceChoice::resolve`].
    pub fn resolve(
        param_device: Option<&str>,
        gpu: Option<&GpuHints>,
        workload: GpuWorkload,
    ) -> Result<Self, Error> {
        match (
            DeviceChoice::resolve(param_device, gpu, workload)?,
            param_device,
        ) {
            (DeviceChoice::Cpu, _) => Ok(Self::Cpu),
            (DeviceChoice::Gpu, Some("gpu")) => Ok(Self::GpuRequired),
            (DeviceChoice::Gpu, _) => Ok(Self::GpuAuto),
        }
    }
}

#[cfg(all(feature = "testing", not(target_arch = "wasm32")))]
#[derive(Clone, Debug)]
pub(crate) enum GpuTestFault {
    Prepare(String),
    FirstInference(String),
}

#[cfg(all(feature = "testing", not(target_arch = "wasm32")))]
thread_local! {
    static TEST_FAULT: RefCell<Option<GpuTestFault>> = const { RefCell::new(None) };
}

#[cfg(all(feature = "testing", not(target_arch = "wasm32")))]
pub(crate) fn set_test_fault(fault: Option<GpuTestFault>) -> Option<GpuTestFault> {
    TEST_FAULT.with(|slot| slot.replace(fault))
}

#[cfg(all(feature = "testing", not(target_arch = "wasm32")))]
fn current_test_fault() -> Option<GpuTestFault> {
    TEST_FAULT.with(|slot| slot.borrow().clone())
}

/// Probes GPU initialization, falling back to CPU under [`ExecutionMode::GpuAuto`].
///
/// # Errors
/// `mode` is [`ExecutionMode::GpuRequired`] and `probe` returns an error.
pub fn probe_gpu<T, E>(
    mode: ExecutionMode,
    label: &str,
    host: &Host,
    probe: impl FnOnce() -> Result<T, E>,
) -> Result<ExecutionMode, Error>
where
    E: fmt::Display,
{
    match mode {
        ExecutionMode::Cpu => Ok(ExecutionMode::Cpu),
        ExecutionMode::GpuAuto => {
            #[cfg(all(feature = "testing", not(target_arch = "wasm32")))]
            if current_test_fault().is_some() {
                return Ok(ExecutionMode::GpuAuto);
            }
            match probe() {
                Ok(_) => Ok(ExecutionMode::GpuAuto),
                Err(error) => {
                    host.log(
                        log_level::WARN,
                        &format!(
                            "{label}: GPU initialization failed ({error}); falling back to CPU"
                        ),
                    );
                    Ok(ExecutionMode::Cpu)
                }
            }
        }
        ExecutionMode::GpuRequired => {
            #[cfg(all(feature = "testing", not(target_arch = "wasm32")))]
            if current_test_fault().is_some() {
                return Ok(ExecutionMode::GpuRequired);
            }
            probe().map_err(|error| Error(format!("GPU initialization failed: {error}")))?;
            Ok(ExecutionMode::GpuRequired)
        }
    }
}

type CpuBuilder<R, E> = Box<dyn FnOnce() -> Result<R, E>>;

enum RunnerState<R, E> {
    Cpu(R),
    GpuFixed(R),
    GpuAuto {
        gpu: R,
        build_cpu: Option<CpuBuilder<R, E>>,
    },
    #[cfg(all(feature = "testing", not(target_arch = "wasm32")))]
    InjectedFirstFailure {
        message: String,
        allow_fallback: bool,
        build_cpu: Option<CpuBuilder<R, E>>,
    },
}

/// Runs a model with automatic CPU fallback on preparation or first-inference errors.
pub struct FallbackRunner<R, E = Error> {
    label: String,
    state: RunnerState<R, E>,
    warning: Option<String>,
}

impl<R, E> FallbackRunner<R, E> {
    /// Creates a runner backed by a CPU runnable.
    #[must_use]
    pub fn cpu(runnable: R) -> Self {
        Self {
            label: String::new(),
            state: RunnerState::Cpu(runnable),
            warning: None,
        }
    }

    /// Creates a runner backed by a required GPU runnable that never falls back to CPU.
    #[must_use]
    pub fn gpu_required(runnable: R) -> Self {
        Self {
            label: String::new(),
            state: RunnerState::GpuFixed(runnable),
            warning: None,
        }
    }

    /// Creates a runner backed by a GPU runnable that rebuilds a CPU runnable via `build_cpu`
    /// if the first inference returns an error.
    #[must_use]
    pub fn gpu_auto(
        label: impl Into<String>,
        gpu: R,
        build_cpu: impl FnOnce() -> Result<R, E> + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            state: RunnerState::GpuAuto {
                gpu,
                build_cpu: Some(Box::new(build_cpu)),
            },
            warning: None,
        }
    }

    /// Prepares a runnable according to `mode`, falling back to `fallback_cpu` with a queued
    /// warning if GPU preparation fails under [`ExecutionMode::GpuAuto`].
    ///
    /// # Errors
    /// Returns the error from `fallback_cpu` or, under [`ExecutionMode::GpuRequired`], from
    /// `prepare_gpu`.
    pub fn prepare(
        mode: ExecutionMode,
        label: impl Into<String>,
        prepare_gpu: impl FnOnce() -> Result<R, E>,
        fallback_cpu: impl FnOnce() -> Result<R, E> + 'static,
    ) -> Result<Self, E>
    where
        E: fmt::Display + From<Error>,
    {
        let label = label.into();
        #[cfg(all(feature = "testing", not(target_arch = "wasm32")))]
        if mode != ExecutionMode::Cpu
            && let Some(fault) = current_test_fault()
        {
            return match fault {
                GpuTestFault::Prepare(message) => match mode {
                    ExecutionMode::GpuRequired => Err(E::from(Error::new(message))),
                    ExecutionMode::GpuAuto => {
                        let warning = format!(
                            "{label}: GPU model preparation failed ({message}); falling back to CPU"
                        );
                        let cpu = fallback_cpu()?;
                        Ok(Self {
                            label,
                            state: RunnerState::Cpu(cpu),
                            warning: Some(warning),
                        })
                    }
                    ExecutionMode::Cpu => unreachable!(),
                },
                GpuTestFault::FirstInference(message) => Ok(Self {
                    label,
                    state: RunnerState::InjectedFirstFailure {
                        message,
                        allow_fallback: mode == ExecutionMode::GpuAuto,
                        build_cpu: Some(Box::new(fallback_cpu)),
                    },
                    warning: None,
                }),
            };
        }

        match mode {
            ExecutionMode::Cpu => Ok(Self {
                label,
                state: RunnerState::Cpu(fallback_cpu()?),
                warning: None,
            }),
            ExecutionMode::GpuRequired => Ok(Self {
                label,
                state: RunnerState::GpuFixed(prepare_gpu()?),
                warning: None,
            }),
            ExecutionMode::GpuAuto => match prepare_gpu() {
                Ok(gpu) => Ok(Self {
                    label,
                    state: RunnerState::GpuAuto {
                        gpu,
                        build_cpu: Some(Box::new(fallback_cpu)),
                    },
                    warning: None,
                }),
                Err(error) => {
                    let warning = format!(
                        "{label}: GPU model preparation failed ({error}); falling back to CPU"
                    );
                    let cpu = fallback_cpu()?;
                    Ok(Self {
                        label,
                        state: RunnerState::Cpu(cpu),
                        warning: Some(warning),
                    })
                }
            },
        }
    }

    /// Runs `infer` on the active runnable. Under [`ExecutionMode::GpuAuto`], a first-inference
    /// error rebuilds the CPU runnable, queues a warning, and continues on CPU.
    ///
    /// # Errors
    /// Returns the inference error (or CPU rebuild error on fallback). After one successful GPU
    /// inference, later errors are returned without falling back.
    pub fn run<O>(&mut self, mut infer: impl FnMut(&mut R) -> Result<O, E>) -> Result<O, E>
    where
        E: fmt::Display + From<Error>,
    {
        match &mut self.state {
            RunnerState::Cpu(runnable) | RunnerState::GpuFixed(runnable) => infer(runnable),
            RunnerState::GpuAuto { gpu, build_cpu } => match infer(gpu) {
                Ok(output) => {
                    *build_cpu = None;
                    Ok(output)
                }
                Err(gpu_error) => {
                    let Some(builder) = build_cpu.take() else {
                        return Err(gpu_error);
                    };
                    let mut cpu = builder()?;
                    self.warning = Some(format!(
                        "{}: GPU inference failed ({gpu_error}); falling back to CPU",
                        self.label
                    ));
                    let output = infer(&mut cpu);
                    self.state = RunnerState::Cpu(cpu);
                    output
                }
            },
            #[cfg(all(feature = "testing", not(target_arch = "wasm32")))]
            RunnerState::InjectedFirstFailure {
                message,
                allow_fallback,
                build_cpu,
            } => {
                let message = message.clone();
                if !*allow_fallback {
                    return Err(E::from(Error::new(message)));
                }
                let Some(builder) = build_cpu.take() else {
                    return Err(E::from(Error::new(message)));
                };
                let mut cpu = builder()?;
                self.warning = Some(format!(
                    "{}: GPU inference failed ({message}); falling back to CPU",
                    self.label
                ));
                let output = infer(&mut cpu);
                self.state = RunnerState::Cpu(cpu);
                output
            }
        }
    }

    /// Takes any queued fallback warning message.
    #[must_use]
    pub fn take_warning(&mut self) -> Option<String> {
        self.warning.take()
    }

    /// Logs any queued fallback warning through `host` at [`log_level::WARN`].
    pub fn log_warning(&mut self, host: &Host) {
        if let Some(warning) = self.warning.take() {
            host.log(log_level::WARN, &warning);
        }
    }

    /// Queues any pending fallback warning on `out` at [`log_level::WARN`].
    pub fn emit_warning(&mut self, out: &mut Emitter) {
        if let Some(warning) = self.warning.take() {
            out.log(log_level::WARN, &warning);
        }
    }

    /// Whether the runner is currently executing on CPU.
    #[must_use]
    pub fn is_cpu(&self) -> bool {
        matches!(self.state, RunnerState::Cpu(_))
    }
}
