use std::fmt;

/// Failure while acquiring a GPU context, with the platform reason as its
/// [`source`](std::error::Error::source).
#[derive(Debug)]
pub struct GpuError(Cause, Vec<(String, String)>);

/// Why [`GpuContext::poll`](crate::GpuContext::poll) did not finish.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum GpuPollError {
    /// The awaited work did not finish within the poll's timeout.
    Timeout,
    /// The awaited submission is not one this device accepted.
    SubmissionMismatch,
    /// The device is lost and finishes no more work.
    DeviceLost,
}

impl fmt::Display for GpuPollError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Timeout => "the GPU work did not finish in time",
            Self::SubmissionMismatch => "the device did not accept the awaited submission",
            Self::DeviceLost => "the GPU device is lost",
        })
    }
}

impl std::error::Error for GpuPollError {}

/// The step of acquiring a GPU context that failed.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum GpuAcquisitionStep {
    /// No suitable adapter was found.
    Adapter,
    /// The adapter could not create a device.
    Device,
    /// A backend's instance did not start (on Windows, DX12 with its shader compiler).
    Instance,
    /// `ALPHA2_GPU_ADAPTER` names no adapter that renders.
    Pin,
    /// No hardware adapter made a device, and software adapters were not wanted.
    NoHardwareAdapter,
}

// Browser WebGPU has one instance, one adapter and no pin, so wasm uses only the first two.
#[derive(Debug)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
enum Cause {
    Adapter(wgpu::RequestAdapterError),
    Device(wgpu::RequestDeviceError),
    Instance {
        backend: &'static str,
        compiler: String,
    },
    Pin(String),
    NoHardwareAdapter {
        software: Vec<String>,
        refusals: Vec<(String, String)>,
        seen: Vec<crate::AdapterRecord>,
    },
}

impl GpuError {
    pub(crate) const fn adapter(error: wgpu::RequestAdapterError) -> Self {
        Self(Cause::Adapter(error), Vec::new())
    }

    pub(crate) const fn device(error: wgpu::RequestDeviceError) -> Self {
        Self(Cause::Device(error), Vec::new())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) const fn instance(backend: &'static str, compiler: String) -> Self {
        Self(Cause::Instance { backend, compiler }, Vec::new())
    }

    /// A DX12 backend that lists no adapter because its shader compiler did not load. Reported
    /// as [`GpuAcquisitionStep::Instance`].
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub fn no_dx12_adapter() -> Self {
        Self::instance("DX12", crate::dx12_shader_compiler().to_string())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) const fn pin(reason: String) -> Self {
        Self(Cause::Pin(reason), Vec::new())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) const fn no_hardware(
        software: Vec<String>,
        refusals: Vec<(String, String)>,
        seen: Vec<crate::AdapterRecord>,
    ) -> Self {
        Self(
            Cause::NoHardwareAdapter {
                software,
                refusals,
                seen,
            },
            Vec::new(),
        )
    }

    /// Every adapter a request under [`crate::SoftwareAdapters::Refuse`] listed, with why none
    /// rendered; empty for other errors.
    #[must_use]
    pub fn adapters_seen(&self) -> &[crate::AdapterRecord] {
        match &self.0 {
            Cause::NoHardwareAdapter { seen, .. } => seen,
            _ => &[],
        }
    }

    /// This error, also naming every adapter a request tried and why each failed.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn tried(mut self, attempts: Vec<(String, String)>) -> Self {
        self.1 = attempts;
        self
    }

    /// The step that failed.
    #[must_use]
    pub const fn step(&self) -> GpuAcquisitionStep {
        match self.0 {
            Cause::Adapter(_) => GpuAcquisitionStep::Adapter,
            Cause::Device(_) => GpuAcquisitionStep::Device,
            Cause::Instance { .. } => GpuAcquisitionStep::Instance,
            Cause::Pin(_) => GpuAcquisitionStep::Pin,
            Cause::NoHardwareAdapter { .. } => GpuAcquisitionStep::NoHardwareAdapter,
        }
    }
}

impl std::error::Error for GpuError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.0 {
            Cause::Adapter(error) => Some(error),
            Cause::Device(error) => Some(error),
            Cause::Instance { .. } | Cause::Pin(_) | Cause::NoHardwareAdapter { .. } => None,
        }
    }
}

impl fmt::Display for GpuError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_cause(formatter)?;
        if self.1.len() > 1 {
            for (adapter, reason) in &self.1 {
                write!(formatter, "; tried {adapter}: {reason}")?;
            }
        }
        Ok(())
    }
}

impl GpuError {
    fn fmt_cause(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Cause::Adapter(error) => write!(formatter, "could not acquire a GPU adapter: {error}"),
            Cause::Device(error) => write!(formatter, "could not acquire a GPU device: {error}"),
            Cause::Instance { backend, compiler } if compiler.is_empty() => {
                write!(formatter, "the {backend} backend did not start")
            }
            Cause::Instance { backend, compiler } => write!(
                formatter,
                "the {backend} backend did not start (shader compiler: {compiler}): is the file there?"
            ),
            Cause::Pin(reason) => formatter.write_str(reason),
            Cause::NoHardwareAdapter {
                software, refusals, ..
            } => {
                formatter.write_str("no hardware GPU")?;
                if !software.is_empty() {
                    write!(
                        formatter,
                        "; only software adapters ({}), which are not used here",
                        software.join(", ")
                    )?;
                }
                if refusals.is_empty() && software.is_empty() {
                    formatter.write_str(": no GPU adapter was found")?;
                }
                for (adapter, reason) in refusals {
                    write!(formatter, "; {adapter}: {reason}")?;
                }
                Ok(())
            }
        }
    }
}
