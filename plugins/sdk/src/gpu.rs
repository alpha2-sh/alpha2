use serde::{Deserialize, Serialize};

use crate::Error;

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
