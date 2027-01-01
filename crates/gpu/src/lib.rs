//! GPU device acquisition, adapter classification ([`Capabilities`]), queue access shared with
//! native code ([`ExternalQueueLock`]), and collection of uncaptured errors and device losses
//! ([`GpuDiagnosticLog`]).
//!
//! # `wgpu` interop
//!
//! The default API names no `wgpu` type. Items that hand out or adopt `wgpu` handles are
//! documented only with the `wgpu-interop` feature, which also re-exports `wgpu` and follows its
//! major version. Without the feature they are hidden and not part of the public API.

#![cfg_attr(
    not(any(
        all(feature = "validation-log", windows),
        all(
            feature = "lossy-device",
            any(target_os = "linux", target_os = "android")
        )
    )),
    forbid(unsafe_code)
)]

mod acquisition;
mod adapter_choice;
mod adapter_pin;
mod capabilities;
mod context;
mod diagnostic;
mod error;
mod instance;
#[cfg(all(
    feature = "lossy-device",
    any(target_os = "linux", target_os = "android")
))]
#[doc(hidden)]
#[allow(unsafe_code)]
pub mod lossy;
mod rate;
#[cfg(feature = "validation-log")]
pub mod validation_log;
mod watchdog;

pub use acquisition::{AcquisitionGuard, serialize_acquisition};
pub use adapter_choice::{
    AdapterChoiceReport, AdapterOrder, AdapterRecord, ChoiceReason, GPU_ENCODE_CODECS,
    decode_refusals, encode_elsewhere, explain_choice, rank_adapters,
};
pub use adapter_pin::{AdapterPolicy, gl_version_supported, high_performance_rank, product_order};
pub use capabilities::{
    Capabilities, CapabilityTier, IntermediateFormat, PluginAdapterClass, PluginGpuBackend,
    PluginGpuInfo, classify_plugin_gpu, classify_plugin_gpu_from_adapters, software_adapter,
    software_renderer_name,
};
pub use context::{
    AcceptedDevice, AdapterRefusals, ExternalQueueLock, GpuContext, OpenedDevice, ProductRequest,
    SoftwareAdapters, SubmitTimings, Submitted, probe_plugin_gpu, product_backends,
    required_limits,
};
pub use diagnostic::{
    GpuDiagnostic, GpuDiagnosticHandler, GpuDiagnosticLog, GpuDiagnosticSnapshot, GpuErrorKind,
    LossFlag, MAX_DIAGNOSTIC_MESSAGE_BYTES,
};
pub use error::{GpuAcquisitionStep, GpuError, GpuPollError};
#[cfg(not(target_arch = "wasm32"))]
pub use instance::keep_driver_loaded;
#[cfg(all(feature = "serial-acquisition", not(target_arch = "wasm32")))]
pub use instance::keep_no_instance_for_acquisitions;
pub use instance::{
    Dx12Compiler, InstanceSettings, InstanceSettingsError, ShaderCompiler, configure_instances,
    dx12_shader_compiler, instance_descriptor, instance_settings, new_instance, shader_compiler_of,
};
pub use rate::{
    FrameMeasurement, GpuRate, MARGIN, PassKey, SpanTrust, UNCALIBRATED_MS_PER_UNIT_PIXEL,
};
pub use watchdog::{
    WATCHDOG_MS, hung_threshold_ms, set_watchdog_ms, submission_budget_ms, watchdog_ms,
};
/// The `wgpu` this crate is built on. Interop callers should name `wgpu` types through this path
/// rather than depend on their own `wgpu` version.
#[cfg(feature = "wgpu-interop")]
pub use wgpu;
