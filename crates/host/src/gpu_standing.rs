//! What the host's GPU device offers, compared when another device takes its place.

use crate::host::{Host, HostDevice};
use crate::lifecycle::LostGpu;

#[derive(Clone, Debug, Default)]
pub(crate) struct GpuStanding {
    pub(crate) adapter: Option<GpuAdapter>,
    pub(crate) no_hardware_decode: Option<String>,
    pub(crate) no_gpu_output: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct GpuAdapter {
    pub(crate) name: String,
    pub(crate) vendor: u32,
    pub(crate) device: u32,
}

impl GpuStanding {
    pub(crate) fn of(host: &Host, adapter: wgpu::AdapterInfo) -> Self {
        Self {
            adapter: Some(GpuAdapter {
                name: adapter.name,
                vendor: adapter.vendor,
                device: adapter.device,
            }),
            no_hardware_decode: host.hardware_decode_unavailable.clone(),
            no_gpu_output: host.gpu_output_capability().err(),
        }
    }

    pub(crate) fn lost_on(&self, now: &HostDevice) -> Option<LostGpu> {
        let was = self.adapter.as_ref()?;
        let newly = |before: &Option<String>, now: &Option<String>| {
            now.clone().filter(|_| before.is_none())
        };
        let reason = match &now.standing.adapter {
            None => format!(
                "its new device was not made, and the host renders on the CPU{}",
                now.renderer_reason
                    .as_ref()
                    .map(|reason| format!(" ({reason})"))
                    .unwrap_or_default()
            ),
            Some(is) if (is.vendor, is.device) != (was.vendor, was.device) => {
                format!(
                    "its new device was not made, and the host goes on with {}",
                    is.name
                )
            }
            Some(_) => {
                if let Some(reason) =
                    newly(&self.no_hardware_decode, &now.standing.no_hardware_decode)
                {
                    format!("its new device does not decode video: {reason}")
                } else {
                    let reason = newly(&self.no_gpu_output, &now.standing.no_gpu_output)?;
                    format!("its new device does not encode video: {reason}")
                }
            }
        };
        Some(LostGpu {
            name: was.name.clone(),
            reason,
        })
    }
}
