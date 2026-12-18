//! Hardware `wgpu` adapter probe shared by first-party plugin GPU parity tests.

use std::sync::OnceLock;

const SOFTWARE_RENDERER_NAMES: [&str; 6] = [
    "mesa offscreen",
    "swiftshader",
    "llvmpipe",
    "lavapipe",
    "microsoft basic render",
    "warp",
];

/// Summary of the hardware `wgpu` adapter selected with `tract-wgpu`'s adapter options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardwareAdapter {
    /// Adapter name reported by `wgpu`.
    pub name: String,
    /// Hardware device type reported by `wgpu`.
    pub device_type: wgpu::DeviceType,
    /// Native compute backend reported by `wgpu`.
    pub backend: wgpu::Backend,
}

fn is_software_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SOFTWARE_RENDERER_NAMES
        .iter()
        .any(|software| lower.contains(software))
}

/// Reports whether `info` describes a hardware adapter on a native compute backend.
#[must_use]
pub fn is_hardware_adapter(info: &wgpu::AdapterInfo) -> bool {
    matches!(
        info.device_type,
        wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
    ) && matches!(
        info.backend,
        wgpu::Backend::Vulkan | wgpu::Backend::Metal | wgpu::Backend::Dx12
    ) && !is_software_name(&info.name)
}

fn renderer_is_cpu() -> bool {
    std::env::var("ALPHA2_RENDERER").is_ok_and(|value| value.eq_ignore_ascii_case("cpu"))
}

fn probe_once() -> Option<HardwareAdapter> {
    if renderer_is_cpu() {
        return None;
    }
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .ok()?;
    let info = adapter.get_info();
    if !is_hardware_adapter(&info) {
        return None;
    }
    Some(HardwareAdapter {
        name: info.name,
        device_type: info.device_type,
        backend: info.backend,
    })
}

/// Probes `wgpu` once per process with high-performance preference and no fallback adapter.
#[must_use]
pub fn probe_hardware_gpu() -> Option<&'static HardwareAdapter> {
    static PROBED: OnceLock<Option<HardwareAdapter>> = OnceLock::new();
    PROBED.get_or_init(probe_once).as_ref()
}

/// The hardware `wgpu` adapter, or `None` after reporting the missing `hardware-gpu` capability
/// through the test contract for `suite` (the crate name) and `test` (the test's name).
///
/// # Panics
/// When `ALPHA2_REQUIRE` names `hardware-gpu` and there is no hardware adapter.
#[must_use]
pub fn hardware_gpu(suite: &str, test: &str) -> Option<&'static HardwareAdapter> {
    let adapter = probe_hardware_gpu();
    if adapter.is_none() {
        let reason = if renderer_is_cpu() {
            "ALPHA2_RENDERER=cpu"
        } else {
            "no hardware wgpu adapter"
        };
        alpha2_test_support::skip_at(
            suite,
            test,
            alpha2_test_support::Capability::HardwareGpu,
            format_args!("{reason}"),
        );
    }
    adapter
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(
        name: &str,
        device_type: wgpu::DeviceType,
        backend: wgpu::Backend,
    ) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: name.to_owned(),
            vendor: 0,
            device: 0,
            device_type,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: String::new(),
            backend,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: Some(false),
            limit_bucket: None,
        }
    }

    #[test]
    fn hardware_classifier_accepts_hardware_and_rejects_software_virtual_and_gl() {
        assert!(is_hardware_adapter(&info(
            "Discrete Adapter",
            wgpu::DeviceType::DiscreteGpu,
            wgpu::Backend::Vulkan
        )));
        assert!(is_hardware_adapter(&info(
            "Unified Adapter",
            wgpu::DeviceType::IntegratedGpu,
            wgpu::Backend::Metal
        )));
        assert!(is_hardware_adapter(&info(
            "Desktop Adapter",
            wgpu::DeviceType::DiscreteGpu,
            wgpu::Backend::Dx12
        )));
        assert!(!is_hardware_adapter(&info(
            "llvmpipe",
            wgpu::DeviceType::Cpu,
            wgpu::Backend::Vulkan
        )));
        assert!(!is_hardware_adapter(&info(
            "Microsoft Basic Render Driver",
            wgpu::DeviceType::IntegratedGpu,
            wgpu::Backend::Dx12
        )));
        assert!(!is_hardware_adapter(&info(
            "Paravirtual GPU",
            wgpu::DeviceType::VirtualGpu,
            wgpu::Backend::Metal
        )));
        assert!(!is_hardware_adapter(&info(
            "Discrete Adapter",
            wgpu::DeviceType::DiscreteGpu,
            wgpu::Backend::Gl
        )));
    }
}
